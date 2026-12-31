// Shared git fixture and receipt helpers for scripts/test_merge_queue.mjs.
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { execFileSync, spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

export const SCRIPT_PATH = fileURLToPath(new URL('../merge-queue.mjs', import.meta.url));
export const CLEAN_ENV = {
  ...Object.fromEntries(
    Object.entries(process.env).filter(
      ([key]) =>
        !key.startsWith('GIT_') &&
        !key.startsWith('MERGE_QUEUE_') &&
        !key.startsWith('ALAN_BLIND_REVIEW_'),
    ),
  ),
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
    reviewer_model: 'gpt-6.3-astra',
    reviewer_family: 'openai',
    reviewer_flagship: true,
    isolation: { mode: 'ro', backend: 'llmfs-tool-free' },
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

export function installLayerBStubsOnMain(work, stageLog, { fakeCargoDir } = {}) {
  const logStub = (name, failEnv = null) =>
    `#!/usr/bin/env node\nimport fs from 'node:fs';\n` +
    `fs.appendFileSync(${JSON.stringify(stageLog)}, JSON.stringify({ stage: ${JSON.stringify(name)}, argv: process.argv.slice(2), base: process.env.ALAN_MQ_BASE_SHA, candidate: process.env.ALAN_MQ_CANDIDATE_SHA, isCore: process.env.ALAN_MQ_IS_CORE }) + '\\n');\n` +
    (failEnv ? `if (process.env.${failEnv} === '1') { console.error('${name} forced fail'); process.exit(1); }\n` : '');
  git(work, 'checkout', '-q', 'main');
  writeFileRel(work, 'Cargo.toml', '[package]\nname = "alan"\nversion = "0.1.0"\n');
  writeFileRel(
    work,
    'scripts/check-quality.sh',
    `#!/bin/sh\nnode -e 'require("node:fs").appendFileSync(${JSON.stringify(stageLog)}, JSON.stringify({stage:"quality"})+"\\n")'\n`,
  );
  fs.chmodSync(path.join(work, 'scripts/check-quality.sh'), 0o755);
  writeFileRel(work, 'scripts/verify-changed.mjs', logStub('verify-changed'));
  writeFileRel(work, 'scripts/diff-mutants.mjs', logStub('diff-mutants', 'TEST_FAIL_MUTANTS'));
  writeFileRel(work, 'scripts/run-golden-e2e.mjs', logStub('golden-e2e'));
  writeFileRel(work, 'scripts/abba-bench.mjs', logStub('abba-bench', 'TEST_FAIL_ABBA'));
  git(work, 'add', '.');
  git(work, 'commit', '-qm', 'add layer-b gate stubs');
  git(work, 'push', '-q', 'origin', 'main');

  if (fakeCargoDir) {
    fs.mkdirSync(fakeCargoDir, { recursive: true });
    const fakeCargo = path.join(fakeCargoDir, 'cargo');
    fs.writeFileSync(
      fakeCargo,
      `#!/usr/bin/env node
import fs from 'node:fs';
import path from 'node:path';
const args = process.argv.slice(2);
if (args[0] === 'metadata') {
  console.log(JSON.stringify({ target_directory: path.join(process.cwd(), 'target') }));
  process.exit(0);
}
fs.appendFileSync(${JSON.stringify(stageLog)}, JSON.stringify({ stage: 'cargo', argv: args }) + '\\n');
const tIdx = args.indexOf('--target-dir');
const targetDir = tIdx >= 0 ? args[tIdx + 1] : path.join(process.cwd(), 'target');
const testIdx = args.indexOf('--test');
const targetName = testIdx >= 0 ? args[testIdx + 1] : 'smoke_test';
const exe = path.join(targetDir, 'debug', 'deps', targetName + '-fake');
fs.mkdirSync(path.dirname(exe), { recursive: true });
fs.writeFileSync(exe, '#!/bin/sh\\nexit 0\\n', { mode: 0o755 });
console.log(JSON.stringify({ reason: 'compiler-artifact', target: { name: targetName, kind: ['test'] }, profile: { test: true }, executable: exe }));
`,
      { mode: 0o755 },
    );
  }
  return git(work, 'rev-parse', 'HEAD');
}
