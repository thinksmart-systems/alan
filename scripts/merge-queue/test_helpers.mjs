// Shared git fixture and receipt helpers for scripts/test_merge_queue.mjs.
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { execFileSync, spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

export const SCRIPT_PATH = fileURLToPath(new URL('../merge-queue.mjs', import.meta.url));
export const CLEAN_ENV = {
  ...Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith('GIT_'))),
  GIT_CONFIG_NOSYSTEM: '1',
  GIT_CONFIG_GLOBAL: '/dev/null',
};

export function git(cwd, ...args) {
  return execFileSync(
    'git',
    ['-C', cwd, '-c', 'core.hooksPath=/dev/null', '-c', 'commit.gpgsign=false', ...args],
    { env: CLEAN_ENV, encoding: 'utf8' },
  ).trim();
}

export function runCli(args, { cwd = process.cwd(), env = CLEAN_ENV } = {}) {
  return spawnSync(process.execPath, [SCRIPT_PATH, ...args], {
    cwd,
    env,
    encoding: 'utf8',
    maxBuffer: 16 * 1024 ** 2,
  });
}

export function writeFileRel(root, relPath, content) {
  const full = path.join(root, relPath);
  fs.mkdirSync(path.dirname(full), { recursive: true });
  fs.writeFileSync(full, content, 'utf8');
  return full;
}

export function createRepoFixture(t) {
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

export function createBranchCommit(work, branchName, files, message, baseRef = 'origin/main') {
  git(work, 'checkout', '-q', '-B', branchName, baseRef);
  for (const [rel, content] of Object.entries(files)) writeFileRel(work, rel, content);
  git(work, 'add', '.');
  git(work, 'commit', '-qm', message);
  const sha = git(work, 'rev-parse', 'HEAD');
  git(work, 'checkout', '-q', 'main');
  return sha;
}

export function appendBranchCommit(work, branchName, files, message) {
  git(work, 'checkout', '-q', branchName);
  for (const [rel, content] of Object.entries(files)) writeFileRel(work, rel, content);
  git(work, 'add', '.');
  git(work, 'commit', '-qm', message);
  const sha = git(work, 'rev-parse', 'HEAD');
  git(work, 'checkout', '-q', 'main');
  return sha;
}

export function writeReceipt(receiptsDir, name, headSha, baseSha, overrides = {}) {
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

export function installPushRecorderHook(bare, logFile) {
  const hookPath = path.join(bare, 'hooks', 'pre-receive');
  fs.writeFileSync(
    hookPath,
    `#!/bin/sh\nwhile read oldrev newrev refname; do\n  printf '%s %s %s\\n' "$oldrev" "$newrev" "$refname" >> ${JSON.stringify(logFile)}\ndone\n`,
    { mode: 0o755 },
  );
}
