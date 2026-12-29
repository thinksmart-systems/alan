import { test } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { execFileSync, spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const repoRoot = fileURLToPath(new URL('../', import.meta.url));
const hookSource = path.join(repoRoot, '.githooks', 'pre-push');

const cleanEnv = Object.fromEntries(
  Object.entries(process.env).filter(([key]) => !key.startsWith('GIT_')),
);

function runGit(cwd, args, env = cleanEnv) {
  return spawnSync(
    'git',
    ['-C', cwd, '-c', 'commit.gpgsign=false', ...args],
    { env, encoding: 'utf8' },
  );
}

function mustGit(cwd, ...args) {
  return execFileSync(
    'git',
    ['-C', cwd, '-c', 'commit.gpgsign=false', ...args],
    { env: cleanEnv, encoding: 'utf8' },
  ).trim();
}

function writeRepoFile(root, relPath, content) {
  const full = path.join(root, relPath);
  fs.mkdirSync(path.dirname(full), { recursive: true });
  fs.writeFileSync(full, content, 'utf8');
}

function readLog(logPath) {
  if (!fs.existsSync(logPath)) return [];
  return fs
    .readFileSync(logPath, 'utf8')
    .split('\n')
    .map((l) => l.trim())
    .filter(Boolean);
}

function setupRepoWithRemote(t, { withOriginMain = true } = {}) {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'alan-pre-push-scope-'));
  t.after(() => fs.rmSync(tmp, { recursive: true, force: true }));

  const remoteDir = path.join(tmp, 'remote.git');
  const workDir = path.join(tmp, 'repo');
  const stubBin = path.join(tmp, 'bin');
  const logFile = path.join(tmp, 'invocations.log');
  fs.mkdirSync(workDir, { recursive: true });
  fs.mkdirSync(stubBin, { recursive: true });

  mustGit(tmp, 'init', '--bare', '-q', remoteDir);
  mustGit(workDir, 'init', '-q', '-b', 'main');
  mustGit(workDir, 'config', 'user.email', 'test@alan.local');
  mustGit(workDir, 'config', 'user.name', 'Alan Test');
  mustGit(workDir, 'remote', 'add', 'origin', remoteDir);

  // Install the real repo pre-push hook and stubbed check-quality.sh + stubbed just.
  fs.mkdirSync(path.join(workDir, '.githooks'), { recursive: true });
  fs.mkdirSync(path.join(workDir, 'scripts'), { recursive: true });
  fs.copyFileSync(hookSource, path.join(workDir, '.githooks', 'pre-push'));
  fs.chmodSync(path.join(workDir, '.githooks', 'pre-push'), 0o755);

  const stubQuality = path.join(workDir, 'scripts', 'check-quality.sh');
  fs.writeFileSync(
    stubQuality,
    `#!/usr/bin/env bash\nset -euo pipefail\nprintf 'quality\\n' >> "\${TEST_LOG_FILE:?}"\nexit "\${TEST_QUALITY_EXIT:-0}"\n`,
    { mode: 0o755 },
  );

  const stubJust = path.join(stubBin, 'just');
  fs.writeFileSync(
    stubJust,
    `#!/usr/bin/env bash\nset -euo pipefail\nprintf 'just:%s\\n' "$*" >> "\${TEST_LOG_FILE:?}"\nif [[ "\${1:-}" == "fast-check" ]]; then exit "\${TEST_FAST_EXIT:-0}"; fi\nif [[ "\${1:-}" == "openspec-check" ]]; then exit "\${TEST_OPENSPEC_EXIT:-0}"; fi\nexit 0\n`,
    { mode: 0o755 },
  );

  writeRepoFile(workDir, 'README.md', '# Alan\n');
  writeRepoFile(workDir, 'crates/alan/src/lib.rs', 'pub fn ok() {}\n');
  mustGit(workDir, 'add', '-A');
  mustGit(workDir, 'commit', '-qm', 'initial');

  if (withOriginMain) {
    // Push initial main before enabling core.hooksPath so origin/main exists as baseline.
    mustGit(workDir, 'push', '-q', 'origin', 'main');
  }

  mustGit(workDir, 'config', 'core.hooksPath', '.githooks');

  const hookEnv = (extra = {}) => ({
    ...cleanEnv,
    PATH: `${stubBin}:${cleanEnv.PATH || ''}`,
    TEST_LOG_FILE: logFile,
    ...extra,
  });

  return { tmp, remoteDir, workDir, stubBin, logFile, hookEnv };
}

test('docs/OpenSpec-only push takes fast path (just fast-check + just openspec-check)', (t) => {
  const fx = setupRepoWithRemote(t);
  mustGit(fx.workDir, 'checkout', '-qb', 'docs/update');
  writeRepoFile(fx.workDir, 'docs/architecture.md', '# Architecture\n');
  writeRepoFile(fx.workDir, 'openspec/changes/demo/proposal.md', '# Proposal\n');
  writeRepoFile(fx.workDir, 'README.md', '# Updated\n');
  mustGit(fx.workDir, 'add', '-A');
  mustGit(fx.workDir, 'commit', '-qm', 'docs only');

  const res = runGit(fx.workDir, ['push', '-u', 'origin', 'docs/update'], fx.hookEnv());
  assert.equal(res.status, 0, res.stdout + res.stderr);
  assert.deepEqual(readLog(fx.logFile), ['just:fast-check', 'just:openspec-check']);
});

test('docs-only push fails closed when openspec-check fails', (t) => {
  const fx = setupRepoWithRemote(t);
  mustGit(fx.workDir, 'checkout', '-qb', 'docs/broken-spec');
  writeRepoFile(fx.workDir, 'openspec/changes/demo/proposal.md', '# Broken\n');
  mustGit(fx.workDir, 'add', '-A');
  mustGit(fx.workDir, 'commit', '-qm', 'broken spec');

  const res = runGit(
    fx.workDir,
    ['push', 'origin', 'docs/broken-spec'],
    fx.hookEnv({ TEST_OPENSPEC_EXIT: '1' }),
  );
  assert.notEqual(res.status, 0);
  assert.deepEqual(readLog(fx.logFile), ['just:fast-check', 'just:openspec-check']);
});

test('code-change push runs full scripts/check-quality.sh gate', (t) => {
  const fx = setupRepoWithRemote(t);
  mustGit(fx.workDir, 'checkout', '-qb', 'feat/rust-change');
  writeRepoFile(fx.workDir, 'crates/alan/src/lib.rs', 'pub fn ok() -> u32 { 1 }\n');
  mustGit(fx.workDir, 'add', '-A');
  mustGit(fx.workDir, 'commit', '-qm', 'rust change');

  const res = runGit(fx.workDir, ['push', 'origin', 'feat/rust-change'], fx.hookEnv());
  assert.equal(res.status, 0, res.stdout + res.stderr);
  assert.deepEqual(readLog(fx.logFile), ['quality']);
});

test('mixed docs+code push and markdown inside crates/ run full quality gate', (t) => {
  const fx = setupRepoWithRemote(t);
  mustGit(fx.workDir, 'checkout', '-qb', 'feat/mixed');
  writeRepoFile(fx.workDir, 'docs/notes.md', '# Notes\n');
  writeRepoFile(fx.workDir, 'scripts/helper.mjs', 'export const x = 1;\n');
  mustGit(fx.workDir, 'add', '-A');
  mustGit(fx.workDir, 'commit', '-qm', 'mixed docs and script');

  const resMixed = runGit(fx.workDir, ['push', 'origin', 'feat/mixed'], fx.hookEnv());
  assert.equal(resMixed.status, 0, resMixed.stdout + resMixed.stderr);
  assert.deepEqual(readLog(fx.logFile), ['quality']);

  // Also test markdown embedded inside crates/ (e.g. include_str! prompts) -> must run full gate.
  fs.rmSync(fx.logFile, { force: true });
  writeRepoFile(fx.workDir, 'crates/agent-engine/prompts/system.md', 'System prompt\n');
  mustGit(fx.workDir, 'add', '-A');
  mustGit(fx.workDir, 'commit', '-qm', 'crate prompt md');

  const resCrateMd = runGit(fx.workDir, ['push', 'origin', 'feat/mixed'], fx.hookEnv());
  assert.equal(resCrateMd.status, 0, resCrateMd.stdout + resCrateMd.stderr);
  assert.deepEqual(readLog(fx.logFile), ['quality']);

  // Script file placed under docs/ must also fail closed to full gate.
  fs.rmSync(fx.logFile, { force: true });
  writeRepoFile(fx.workDir, 'docs/run.sh', '#!/usr/bin/env bash\necho hi\n');
  mustGit(fx.workDir, 'add', '-A');
  mustGit(fx.workDir, 'commit', '-qm', 'shell script under docs');

  const resDocScript = runGit(fx.workDir, ['push', 'origin', 'feat/mixed'], fx.hookEnv());
  assert.equal(resDocScript.status, 0, resDocScript.stdout + resDocScript.stderr);
  assert.deepEqual(readLog(fx.logFile), ['quality']);
});

test('executable harness fixtures and thresholds under docs/harness/ run full quality gate', (t) => {
  const fx = setupRepoWithRemote(t);
  mustGit(fx.workDir, 'checkout', '-qb', 'feat/harness-fixtures');

  // 1. docs/harness/scenarios/* fixture (e.g. JSON scenario used by Rust harness)
  writeRepoFile(
    fx.workDir,
    'docs/harness/scenarios/compaction/degraded_fallback.json',
    '{"name":"degraded_fallback"}\n',
  );
  mustGit(fx.workDir, 'add', '-A');
  mustGit(fx.workDir, 'commit', '-qm', 'harness scenario fixture');

  const resScenario = runGit(
    fx.workDir,
    ['push', 'origin', 'feat/harness-fixtures'],
    fx.hookEnv(),
  );
  assert.equal(resScenario.status, 0, resScenario.stdout + resScenario.stderr);
  assert.deepEqual(readLog(fx.logFile), ['quality']);

  // 2. docs/harness/self_eval/*.env threshold file
  fs.rmSync(fx.logFile, { force: true });
  writeRepoFile(
    fx.workDir,
    'docs/harness/self_eval/promotion_thresholds.v1.env',
    'MIN_PASS_RATE=0.90\n',
  );
  mustGit(fx.workDir, 'add', '-A');
  mustGit(fx.workDir, 'commit', '-qm', 'harness self_eval threshold');

  const resEnv = runGit(
    fx.workDir,
    ['push', 'origin', 'feat/harness-fixtures'],
    fx.hookEnv(),
  );
  assert.equal(resEnv.status, 0, resEnv.stdout + resEnv.stderr);
  assert.deepEqual(readLog(fx.logFile), ['quality']);
});

test('delete-ref push skips quality gates cleanly without failing', (t) => {
  const fx = setupRepoWithRemote(t);
  mustGit(fx.workDir, 'checkout', '-qb', 'docs/temp-branch');
  writeRepoFile(fx.workDir, 'docs/temp.md', '# Temp\n');
  mustGit(fx.workDir, 'add', '-A');
  mustGit(fx.workDir, 'commit', '-qm', 'temp doc');
  const pushCreate = runGit(fx.workDir, ['push', 'origin', 'docs/temp-branch'], fx.hookEnv());
  assert.equal(pushCreate.status, 0, pushCreate.stdout + pushCreate.stderr);

  fs.rmSync(fx.logFile, { force: true });
  const pushDelete = runGit(fx.workDir, ['push', 'origin', '--delete', 'docs/temp-branch'], fx.hookEnv());
  assert.equal(pushDelete.status, 0, pushDelete.stdout + pushDelete.stderr);
  assert.deepEqual(readLog(fx.logFile), []);
});

test('initial push with no remote main base fails closed to full quality gate', (t) => {
  const fx = setupRepoWithRemote(t, { withOriginMain: false });
  writeRepoFile(fx.workDir, 'docs/first.md', '# First\n');
  mustGit(fx.workDir, 'add', '-A');
  mustGit(fx.workDir, 'commit', '-qm', 'docs on unpushed repo');

  const res = runGit(fx.workDir, ['push', 'origin', 'main'], fx.hookEnv());
  assert.equal(res.status, 0, res.stdout + res.stderr);
  assert.deepEqual(readLog(fx.logFile), ['quality']);
});

test('direct hook invocation without stdin falls back to origin/main...HEAD', (t) => {
  const fx = setupRepoWithRemote(t);
  mustGit(fx.workDir, 'checkout', '-qb', 'docs/fallback');
  writeRepoFile(fx.workDir, 'docs/fallback.md', '# Fallback\n');
  mustGit(fx.workDir, 'add', '-A');
  mustGit(fx.workDir, 'commit', '-qm', 'fallback doc');

  const resDocs = spawnSync(path.join(fx.workDir, '.githooks', 'pre-push'), [], {
    cwd: fx.workDir,
    env: fx.hookEnv(),
    input: '',
    encoding: 'utf8',
  });
  assert.equal(resDocs.status, 0, resDocs.stdout + resDocs.stderr);
  assert.deepEqual(readLog(fx.logFile), ['just:fast-check', 'just:openspec-check']);

  fs.rmSync(fx.logFile, { force: true });
  writeRepoFile(fx.workDir, '.github/workflows/ci.yml', 'name: ci\n');
  mustGit(fx.workDir, 'add', '-A');
  mustGit(fx.workDir, 'commit', '-qm', 'workflow edit');

  const resWorkflow = spawnSync(path.join(fx.workDir, '.githooks', 'pre-push'), [], {
    cwd: fx.workDir,
    env: fx.hookEnv(),
    input: '',
    encoding: 'utf8',
  });
  assert.equal(resWorkflow.status, 0, resWorkflow.stdout + resWorkflow.stderr);
  assert.deepEqual(readLog(fx.logFile), ['quality']);
});
