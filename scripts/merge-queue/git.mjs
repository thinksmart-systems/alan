// Git execution hygiene, core-path classification, and warm Cargo target helpers
// for the local single-writer Merge Queue.
import fs from 'node:fs';
import path from 'node:path';
import { spawnSync } from 'node:child_process';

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
  'scripts/merge-queue/',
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

export function cleanGitEnv(baseEnv = process.env) {
  const env = { ...baseEnv };
  for (const key of GIT_ENV_OVERRIDES) delete env[key];
  return env;
}

export function runGit(cwd, args, { allowFail = false, env } = {}) {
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

export function gitOut(cwd, args) {
  return runGit(cwd, args).stdout.trim();
}

export function assertSafeGitName(label, value) {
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

export function resolveMergeBase(repoRoot, a, b) {
  const res = runGit(repoRoot, ['merge-base', a, b], { allowFail: true });
  return res.ok && res.stdout.trim() ? res.stdout.trim() : null;
}

export function isAncestor(repoRoot, ancestorSha, descendantSha) {
  return runGit(repoRoot, ['merge-base', '--is-ancestor', ancestorSha, descendantSha], {
    allowFail: true,
  }).ok;
}

export function classifyRange(repoRoot, baseRef, headRef) {
  const baseSha = resolveCommit(repoRoot, baseRef, 'base');
  const headSha = resolveCommit(repoRoot, headRef, 'head');
  const mergeBase = resolveMergeBase(repoRoot, baseSha, headSha);
  if (!mergeBase) {
    throw new Error(`could not determine merge-base between ${baseRef} and ${headRef}`);
  }
  const diffOut = runGit(repoRoot, [
    'diff',
    '-z',
    '--name-only',
    '--no-renames',
    `${mergeBase}..${headSha}`,
  ]).stdout;
  const classification = classifyChangedPaths(diffOut.split('\0').filter(Boolean));
  return {
    base_ref: baseRef,
    base_sha: baseSha,
    head_ref: headRef,
    head_sha: headSha,
    merge_base: mergeBase,
    ...classification,
  };
}

export function fetchRemoteMain(repoRoot, remote, mainBranch) {
  runGit(repoRoot, [
    'fetch',
    '--no-tags',
    remote,
    `+refs/heads/${mainBranch}:refs/remotes/${remote}/${mainBranch}`,
  ]);
  return resolveCommit(repoRoot, `refs/remotes/${remote}/${mainBranch}`, `${remote}/${mainBranch}`);
}

export function resetWorktreeClean(worktreeDir, sha) {
  runGit(worktreeDir, ['cherry-pick', '--abort'], { allowFail: true });
  runGit(worktreeDir, ['reset', '--hard', sha]);
  runGit(worktreeDir, ['clean', '-fdx']);
}

export function gitCommitterArgs(worktreeDir) {
  const args = ['-c', 'commit.gpgsign=false', '-c', 'core.hooksPath=/dev/null'];
  const nameRes = runGit(worktreeDir, ['config', '--get', 'user.name'], { allowFail: true });
  if (!nameRes.ok || !nameRes.stdout.trim()) args.push('-c', 'user.name=alan-merge-queue');
  const emailRes = runGit(worktreeDir, ['config', '--get', 'user.email'], { allowFail: true });
  if (!emailRes.ok || !emailRes.stdout.trim()) args.push('-c', 'user.email=merge-queue@alan.local');
  return args;
}

export function commitParents(repoRoot, sha) {
  const line = gitOut(repoRoot, ['rev-list', '--parents', '-n', '1', sha]);
  return line.split(/\s+/).slice(1).filter(Boolean);
}

export function listUnmergedFiles(worktreeDir) {
  const out = runGit(worktreeDir, ['diff', '--name-only', '--diff-filter=U'], {
    allowFail: true,
  }).stdout;
  return out
    .split('\n')
    .map((line) => line.trim())
    .filter(Boolean);
}

export function resolveWarmCargoTargetDir(repoRoot, env) {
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
