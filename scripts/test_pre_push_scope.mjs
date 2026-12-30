import { test } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { execFileSync, spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import {
  DEFAULT_MAX_AGE_SECONDS,
  captureStartSnapshot,
  computeCurrentSnapshot,
  resolveStampPath,
  verifyQualityStamp,
  writeQualityStamp,
} from './quality-stamp.mjs';

const repoRoot = fileURLToPath(new URL('../', import.meta.url));
const hookSource = path.join(repoRoot, '.githooks', 'pre-push');
const stampScriptSource = path.join(repoRoot, 'scripts', 'quality-stamp.mjs');
const staticChecksSource = path.join(repoRoot, 'scripts', 'static-checks.mjs');

const cleanEnv = Object.fromEntries(
  Object.entries(process.env).filter(
    ([key]) => !key.startsWith('GIT_') && !key.startsWith('ALAN_'),
  ),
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

function writeRepoFile(root, relPath, content, mode) {
  const full = path.join(root, relPath);
  fs.mkdirSync(path.dirname(full), { recursive: true });
  fs.writeFileSync(full, content, mode ? { encoding: 'utf8', mode } : 'utf8');
}

function readLog(logPath) {
  if (!fs.existsSync(logPath)) return [];
  return fs
    .readFileSync(logPath, 'utf8')
    .split('\n')
    .map((l) => l.trim())
    .filter(Boolean);
}

function setupRepoWithRemote(t, { withOriginMain = true, withActionlint = true } = {}) {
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

  // Install the real repo pre-push hook and quality-stamp helper plus stubbed gate targets.
  fs.mkdirSync(path.join(workDir, '.githooks'), { recursive: true });
  fs.mkdirSync(path.join(workDir, 'scripts'), { recursive: true });
  fs.copyFileSync(hookSource, path.join(workDir, '.githooks', 'pre-push'));
  fs.chmodSync(path.join(workDir, '.githooks', 'pre-push'), 0o755);
  fs.copyFileSync(stampScriptSource, path.join(workDir, 'scripts', 'quality-stamp.mjs'));

  writeRepoFile(
    workDir,
    'scripts/check-rust-quality.sh',
    '#!/usr/bin/env bash\nexit 0\n',
    0o755,
  );

  writeRepoFile(
    workDir,
    'scripts/static-checks.mjs',
    `import fs from 'node:fs';\nfs.appendFileSync(process.env.TEST_LOG_FILE, 'static-checks:skip_release_tools=' + (process.env.ALAN_STATIC_CHECKS_SKIP_RELEASE_TOOLS || '0') + '\\n');\nprocess.exit(Number(process.env.TEST_STATIC_EXIT || 0));\n`,
  );

  writeRepoFile(
    workDir,
    'scripts/check-quality.sh',
    `#!/usr/bin/env bash\nset -euo pipefail\nROOT="$(cd "$(dirname "\${BASH_SOURCE[0]}")/.." && pwd)"\nif [[ "\${TEST_LOG_SKIP_ENVS:-0}" == "1" ]]; then\n  printf 'quality:skips=%s,%s,%s\\n' "\${ALAN_STATIC_CHECKS_SKIP_RELEASE_TOOLS:-unset}" "\${ALAN_RUST_QUALITY_SKIP_FMT:-unset}" "\${ALAN_RUST_QUALITY_SKIP_DOC:-unset}" >> "\${TEST_LOG_FILE:?}"\nelse\n  printf 'quality\\n' >> "\${TEST_LOG_FILE:?}"\nfi\nif [[ "\${TEST_QUALITY_EXIT:-0}" != "0" ]]; then\n  node "$ROOT/scripts/quality-stamp.mjs" clear --repo "$ROOT" || true\n  exit "\${TEST_QUALITY_EXIT}"\nfi\nnode "$ROOT/scripts/quality-stamp.mjs" write --repo "$ROOT" || true\n`,
    0o755,
  );

  const stubJust = path.join(stubBin, 'just');
  fs.writeFileSync(
    stubJust,
    `#!/usr/bin/env bash\nset -euo pipefail\nprintf 'just:%s\\n' "$*" >> "\${TEST_LOG_FILE:?}"\nif [[ "\${1:-}" == "fast-check" ]]; then exit "\${TEST_FAST_EXIT:-0}"; fi\nif [[ "\${1:-}" == "openspec-check" ]]; then exit "\${TEST_OPENSPEC_EXIT:-0}"; fi\nexit 0\n`,
    { mode: 0o755 },
  );

  if (withActionlint) {
    const stubActionlint = path.join(stubBin, 'actionlint');
    fs.writeFileSync(
      stubActionlint,
      `#!/usr/bin/env bash\nset -euo pipefail\nprintf 'actionlint:%s\\n' "$*" >> "\${TEST_LOG_FILE:?}"\nexit "\${TEST_ACTIONLINT_EXIT:-0}"\n`,
      { mode: 0o755 },
    );
  }

  writeRepoFile(workDir, 'README.md', '# Alan\n');
  writeRepoFile(workDir, 'crates/alan/src/lib.rs', 'pub fn ok() {}\n');
  mustGit(workDir, 'add', '-A');
  mustGit(workDir, 'commit', '-qm', 'initial');

  if (withOriginMain) {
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

test('Lane 1: docs/OpenSpec-only push takes fast path (just fast-check + just openspec-check)', (t) => {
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

test('Lane 1: docs-only push fails closed when openspec-check fails', (t) => {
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

test('Lane 2: pure scripts/, hooks, justfile, and workflow pushes run zero-Cargo static-checks + openspec-check (+ actionlint for workflows)', (t) => {
  const fx = setupRepoWithRemote(t);
  mustGit(fx.workDir, 'checkout', '-qb', 'chore/scripts-only');
  writeRepoFile(fx.workDir, 'scripts/helper.mjs', 'export const x = 1;\n');
  writeRepoFile(fx.workDir, 'docs/notes.md', '# Notes\n');
  writeRepoFile(fx.workDir, 'justfile', 'default:\n    @just --list\n');
  mustGit(fx.workDir, 'add', '-A');
  mustGit(fx.workDir, 'commit', '-qm', 'scripts and docs');

  const resScripts = runGit(fx.workDir, ['push', '-u', 'origin', 'chore/scripts-only'], fx.hookEnv());
  assert.equal(resScripts.status, 0, resScripts.stdout + resScripts.stderr);
  assert.deepEqual(readLog(fx.logFile), [
    'static-checks:skip_release_tools=1',
    'just:openspec-check',
  ]);

  // Workflow YAML change also invokes actionlint on the changed workflow without running check-quality.sh.
  fs.rmSync(fx.logFile, { force: true });
  writeRepoFile(fx.workDir, '.github/workflows/ci.yml', 'name: CI\n');
  mustGit(fx.workDir, 'add', '-A');
  mustGit(fx.workDir, 'commit', '-qm', 'workflow edit');

  const resWorkflow = runGit(fx.workDir, ['push', 'origin', 'chore/scripts-only'], fx.hookEnv());
  assert.equal(resWorkflow.status, 0, resWorkflow.stdout + resWorkflow.stderr);
  assert.deepEqual(readLog(fx.logFile), [
    'static-checks:skip_release_tools=1',
    'just:openspec-check',
    'actionlint:-ignore unexpected key "queue" for "concurrency" section .github/workflows/ci.yml',
  ]);

  // Lane 2 fails closed when static-checks or actionlint fails.
  fs.rmSync(fx.logFile, { force: true });
  writeRepoFile(fx.workDir, '.github/workflows/ci.yml', 'name: CI v2\n');
  mustGit(fx.workDir, 'add', '-A');
  mustGit(fx.workDir, 'commit', '-qm', 'broken workflow');

  const resFail = runGit(
    fx.workDir,
    ['push', 'origin', 'chore/scripts-only'],
    fx.hookEnv({ TEST_ACTIONLINT_EXIT: '1' }),
  );
  assert.notEqual(resFail.status, 0);
  assert.deepEqual(readLog(fx.logFile), [
    'static-checks:skip_release_tools=1',
    'just:openspec-check',
    'actionlint:-ignore unexpected key "queue" for "concurrency" section .github/workflows/ci.yml',
  ]);
});

test('Lane 3 fail-closed: Rust, Cargo, release-tools, standalone packaging scripts, mixed script+Rust, skills, formal, and unknown paths run full check-quality.sh', (t) => {
  const cases = [
    ['crates-rust', { 'crates/alan/src/lib.rs': 'pub fn ok() -> u32 { 1 }\n' }],
    ['mixed-script-and-rust', { 'scripts/helper.mjs': 'export const y = 2;\n', 'crates/alan/src/lib.rs': 'pub fn ok() -> u32 { 2 }\n' }],
    ['crate-embedded-md', { 'crates/agent-engine/prompts/system.md': 'System prompt\n' }],
    ['release-tools-rs', { 'scripts/release-tools/src/promote.rs': 'pub fn promote() {}\n' }],
    ['build-lock-rs', { 'scripts/build_lock.rs': 'fn main() {}\n' }],
    ['install-cli-sh', { 'scripts/install-cli.sh': '#!/usr/bin/env bash\necho install\n' }],
    ['test-standalone-dist', { 'scripts/test-standalone-cli-distribution.sh': '#!/usr/bin/env bash\necho dist\n' }],
    ['cargo-toml', { 'Cargo.toml': '[workspace]\nmembers = []\n' }],
    ['rust-toolchain', { 'rust-toolchain.toml': '[toolchain]\nchannel = "1.101.0"\n' }],
    ['agents-skill-md', { '.agents/skills/alan-external-control/SKILL.md': '# Skill\n' }],
    ['doc-script', { 'docs/run.sh': '#!/usr/bin/env bash\necho hi\n' }],
    ['deploy-md', { 'deploy/README.md': '# Deploy\n' }],
    ['formal-qnt', { 'formal/sample.qnt': 'module sample {}\n' }],
    ['unknown-top-level', { 'unknown-top-level.txt': 'mystery\n' }],
  ];

  for (const [slug, files] of cases) {
    const fx = setupRepoWithRemote(t);
    mustGit(fx.workDir, 'checkout', '-qb', `feat/${slug}`);
    for (const [rel, body] of Object.entries(files)) writeRepoFile(fx.workDir, rel, body);
    mustGit(fx.workDir, 'add', '-A');
    mustGit(fx.workDir, 'commit', '-qm', slug);

    const res = runGit(fx.workDir, ['push', 'origin', `feat/${slug}`], fx.hookEnv());
    assert.equal(res.status, 0, `${slug}: ${res.stdout + res.stderr}`);
    assert.deepEqual(readLog(fx.logFile), ['quality'], `${slug} must fail closed to Lane 3`);
  }
});

test('Quality Stamp: clean matching HEAD reuses verified check-quality.sh stamp; dirty tree, new commit, mutated gate script, expired stamp, non-HEAD push, or ALAN_PRE_PUSH_FORCE=1 fail closed', (t) => {
  const fx = setupRepoWithRemote(t);
  mustGit(fx.workDir, 'checkout', '-qb', 'feat/rust-stamped');
  writeRepoFile(fx.workDir, 'crates/alan/src/lib.rs', 'pub fn ok() -> u32 { 42 }\n');
  mustGit(fx.workDir, 'add', '-A');
  mustGit(fx.workDir, 'commit', '-qm', 'rust work');

  // Simulate running check-quality.sh BEFORE git push (writing the stamp on clean HEAD).
  const runQuality = spawnSync(path.join(fx.workDir, 'scripts', 'check-quality.sh'), [], {
    cwd: fx.workDir,
    env: fx.hookEnv(),
    encoding: 'utf8',
  });
  assert.equal(runQuality.status, 0, runQuality.stdout + runQuality.stderr);
  assert.deepEqual(readLog(fx.logFile), ['quality']);
  const stampPath = resolveStampPath(fx.workDir, fx.hookEnv());
  assert.ok(fs.existsSync(stampPath), 'clean check-quality.sh must write worktree-private stamp');
  // Stamp must live inside .git, keeping working tree clean.
  assert.equal(mustGit(fx.workDir, 'status', '--porcelain'), '');

  // 1. Clean matching HEAD reuses the verified stamp without re-running check-quality.sh!
  fs.rmSync(fx.logFile, { force: true });
  const pushReused = runGit(fx.workDir, ['push', '-u', 'origin', 'feat/rust-stamped'], fx.hookEnv());
  assert.equal(pushReused.status, 0, pushReused.stdout + pushReused.stderr);
  assert.deepEqual(readLog(fx.logFile), [], 'matching clean HEAD must reuse stamp');
  assert.match(pushReused.stdout + pushReused.stderr, /reusing verified check-quality\.sh stamp for/);

  // 2. ALAN_PRE_PUSH_FORCE=1 bypasses stamp and forces full check-quality.sh.
  fs.rmSync(fx.logFile, { force: true });
  const forced = spawnSync(path.join(fx.workDir, '.githooks', 'pre-push'), [], {
    cwd: fx.workDir,
    env: fx.hookEnv({ ALAN_PRE_PUSH_FORCE: '1' }),
    input: '',
    encoding: 'utf8',
  });
  assert.equal(forced.status, 0, forced.stdout + forced.stderr);
  assert.deepEqual(readLog(fx.logFile), ['quality']);

  // 3. Untracked or modified dirty file invalidates stamp reuse -> runs full check-quality.sh.
  fs.rmSync(fx.logFile, { force: true });
  writeRepoFile(fx.workDir, 'untracked.tmp', 'dirty\n');
  const dirtyRun = spawnSync(path.join(fx.workDir, '.githooks', 'pre-push'), [], {
    cwd: fx.workDir,
    env: fx.hookEnv(),
    input: '',
    encoding: 'utf8',
  });
  assert.equal(dirtyRun.status, 0, dirtyRun.stdout + dirtyRun.stderr);
  assert.deepEqual(readLog(fx.logFile), ['quality']);
  // Because tree was dirty, check-quality.sh must NOT leave a reusable stamp behind.
  assert.equal(fs.existsSync(stampPath), false, 'dirty check-quality.sh must clear/skip stamp');
  fs.rmSync(path.join(fx.workDir, 'untracked.tmp'));

  // Re-establish clean stamp for subsequent invalidation checks.
  const written = writeQualityStamp(fx.workDir, { env: fx.hookEnv() });
  assert.equal(written.written, true);

  // 4. Expired stamp (> 1800s old) fails closed -> runs check-quality.sh.
  const expired = JSON.parse(fs.readFileSync(stampPath, 'utf8'));
  expired.timestamp_epoch -= DEFAULT_MAX_AGE_SECONDS + 10;
  fs.writeFileSync(stampPath, JSON.stringify(expired, null, 2) + '\n');
  fs.rmSync(fx.logFile, { force: true });
  const expiredRun = spawnSync(path.join(fx.workDir, '.githooks', 'pre-push'), [], {
    cwd: fx.workDir,
    env: fx.hookEnv(),
    input: '',
    encoding: 'utf8',
  });
  assert.equal(expiredRun.status, 0, expiredRun.stdout + expiredRun.stderr);
  assert.deepEqual(readLog(fx.logFile), ['quality']);

  // 5. Mutated gate script (even with matching head_sha/tree_sha in stamp) fails closed.
  const staleGate = JSON.parse(fs.readFileSync(stampPath, 'utf8'));
  staleGate.gate_scripts_sha256 = '0'.repeat(64);
  fs.writeFileSync(stampPath, JSON.stringify(staleGate, null, 2) + '\n');
  const gateCheck = verifyQualityStamp(fx.workDir, { env: fx.hookEnv() });
  assert.equal(gateCheck.ok, false);
  assert.match(gateCheck.reason, /gate scripts changed/);

  // 6. Toolchain version mismatch fails closed.
  writeQualityStamp(fx.workDir, { env: fx.hookEnv() });
  const staleRustc = JSON.parse(fs.readFileSync(stampPath, 'utf8'));
  staleRustc.rustc_version = 'rustc 1.0.0 (stale)';
  fs.writeFileSync(stampPath, JSON.stringify(staleRustc, null, 2) + '\n');
  const rustcCheck = verifyQualityStamp(fx.workDir, { env: fx.hookEnv() });
  assert.equal(rustcCheck.ok, false);
  assert.match(rustcCheck.reason, /rustc toolchain/);

  // 7. New commit invalidates old stamp -> runs full check-quality.sh.
  writeQualityStamp(fx.workDir, { env: fx.hookEnv() });
  writeRepoFile(fx.workDir, 'crates/alan/src/lib.rs', 'pub fn ok() -> u32 { 43 }\n');
  mustGit(fx.workDir, 'add', '-A');
  mustGit(fx.workDir, 'commit', '-qm', 'second rust commit');
  fs.rmSync(fx.logFile, { force: true });
  const newCommitPush = runGit(fx.workDir, ['push', 'origin', 'feat/rust-stamped'], fx.hookEnv());
  assert.equal(newCommitPush.status, 0, newCommitPush.stdout + newCommitPush.stderr);
  assert.deepEqual(readLog(fx.logFile), ['quality']);

  // 8. Pushing a DIFFERENT branch SHA while HEAD has a valid stamp fails closed (no stamp reuse).
  const headSha = mustGit(fx.workDir, 'rev-parse', 'HEAD');
  mustGit(fx.workDir, 'checkout', '-qb', 'feat/other-rust', 'origin/main');
  writeRepoFile(fx.workDir, 'crates/alan/src/lib.rs', 'pub fn ok() -> u32 { 99 }\n');
  mustGit(fx.workDir, 'add', '-A');
  mustGit(fx.workDir, 'commit', '-qm', 'other branch rust');
  mustGit(fx.workDir, 'checkout', '-q', 'feat/rust-stamped');
  assert.equal(mustGit(fx.workDir, 'rev-parse', 'HEAD'), headSha);
  writeQualityStamp(fx.workDir, { env: fx.hookEnv() });
  fs.rmSync(fx.logFile, { force: true });
  const pushOtherBranch = runGit(
    fx.workDir,
    ['push', 'origin', 'feat/other-rust:feat/other-rust'],
    fx.hookEnv(),
  );
  assert.equal(pushOtherBranch.status, 0, pushOtherBranch.stdout + pushOtherBranch.stderr);
  assert.deepEqual(readLog(fx.logFile), ['quality'], 'pushing non-HEAD ref must not reuse HEAD stamp');

  // 9. Partial skip env vars refuse to write stamp.
  const skipped = writeQualityStamp(fx.workDir, {
    env: { ...fx.hookEnv(), ALAN_STATIC_CHECKS_SKIP_RELEASE_TOOLS: '1' },
  });
  assert.equal(skipped.written, false);
  assert.equal(fs.existsSync(stampPath), false);

  // 10. Rapid back-to-back writeQualityStamp calls in the same millisecond never collide on temp file.
  for (let i = 0; i < 5; i++) {
    const res = writeQualityStamp(fx.workDir, { env: fx.hookEnv() });
    assert.equal(res.written, true);
  }

  // 11. Startup snapshot TOCTOU guard: a commit made mid-gate prevents certifying unexamined code.
  const startSnapPath = path.join(fx.tmp, 'start-snap.json');
  const cap = captureStartSnapshot(fx.workDir, startSnapPath, { env: fx.hookEnv() });
  assert.equal(cap.captured, true);
  writeRepoFile(fx.workDir, 'crates/alan/src/lib.rs', 'pub fn ok() -> u32 { 777 }\n');
  mustGit(fx.workDir, 'add', '-A');
  mustGit(fx.workDir, 'commit', '-qm', 'mid-gate commit');
  const midGateWrite = writeQualityStamp(fx.workDir, {
    env: fx.hookEnv(),
    expectedSnapshotPath: startSnapPath,
  });
  assert.equal(midGateWrite.written, false);
  assert.match(midGateWrite.reason, /changed while quality gate was running/);
  assert.equal(fs.existsSync(stampPath), false, 'mid-gate mutation must clear stamp');

  // 12. Missing startup snapshot (dirty at startup) also prevents writing a stamp even if cleaned later.
  const missingSnapPath = path.join(fx.tmp, 'missing-snap.json');
  writeRepoFile(fx.workDir, 'temp-dirty.txt', 'dirty at start\n');
  const dirtyCap = captureStartSnapshot(fx.workDir, missingSnapPath, { env: fx.hookEnv() });
  assert.equal(dirtyCap.captured, false);
  fs.rmSync(path.join(fx.workDir, 'temp-dirty.txt'));
  const dirtyStartWrite = writeQualityStamp(fx.workDir, {
    env: fx.hookEnv(),
    expectedSnapshotPath: missingSnapPath,
  });
  assert.equal(dirtyStartWrite.written, false);
  assert.match(dirtyStartWrite.reason, /missing clean startup snapshot/);
  assert.equal(fs.existsSync(stampPath), false);
});

test('quality-stamp resolves rustc -vV from target repoRoot cwd (not caller cwd)', (t) => {
  const fx = setupRepoWithRemote(t);
  const stubRustc = path.join(fx.stubBin, 'rustc');
  fs.writeFileSync(
    stubRustc,
    '#!/usr/bin/env bash\nprintf "rustc 1.101.0 (cwd=%s)\\n" "$(pwd -P)"\n',
    { mode: 0o755 },
  );
  const snap = computeCurrentSnapshot(fx.workDir, { env: fx.hookEnv() });
  assert.equal(
    snap.rustc_version,
    `rustc 1.101.0 (cwd=${fs.realpathSync.native(fx.workDir)})`,
  );
});

test('Lane 3 strips ambient skip env vars before invoking scripts/check-quality.sh', (t) => {
  const fx = setupRepoWithRemote(t);
  mustGit(fx.workDir, 'checkout', '-qb', 'feat/release-tools-skip-strip');
  writeRepoFile(fx.workDir, 'scripts/release-tools/src/promote.rs', 'pub fn check() {}\n');
  mustGit(fx.workDir, 'add', '-A');
  mustGit(fx.workDir, 'commit', '-qm', 'release-tools change');

  const res = runGit(
    fx.workDir,
    ['push', 'origin', 'feat/release-tools-skip-strip'],
    fx.hookEnv({
      TEST_LOG_SKIP_ENVS: '1',
      ALAN_STATIC_CHECKS_SKIP_RELEASE_TOOLS: '1',
      ALAN_RUST_QUALITY_SKIP_FMT: '1',
      ALAN_RUST_QUALITY_SKIP_DOC: '1',
    }),
  );
  assert.equal(res.status, 0, res.stdout + res.stderr);
  assert.deepEqual(readLog(fx.logFile), ['quality:skips=unset,unset,unset']);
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

test('direct hook invocation without stdin falls back to origin/main...HEAD across Lane 1, Lane 2, and Lane 3', (t) => {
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
  assert.deepEqual(readLog(fx.logFile), [
    'static-checks:skip_release_tools=1',
    'just:openspec-check',
    'actionlint:-ignore unexpected key "queue" for "concurrency" section .github/workflows/ci.yml',
  ]);

  fs.rmSync(fx.logFile, { force: true });
  writeRepoFile(fx.workDir, 'crates/alan/src/lib.rs', 'pub fn ok() -> u32 { 7 }\n');
  mustGit(fx.workDir, 'add', '-A');
  mustGit(fx.workDir, 'commit', '-qm', 'rust edit');

  const resRust = spawnSync(path.join(fx.workDir, '.githooks', 'pre-push'), [], {
    cwd: fx.workDir,
    env: fx.hookEnv(),
    input: '',
    encoding: 'utf8',
  });
  assert.equal(resRust.status, 0, resRust.stdout + resRust.stderr);
  assert.deepEqual(readLog(fx.logFile), ['quality']);
});

test('static-checks.mjs and check-quality.sh honor skip toggle, unset ambient skip, and respect explicit RUSTC_WRAPPER="" opt-out', () => {
  const src = fs.readFileSync(staticChecksSource, 'utf8');
  assert.match(
    src,
    /if\s*\(\s*process\.env\.ALAN_STATIC_CHECKS_SKIP_RELEASE_TOOLS\s*!==\s*'1'\s*\)\s*\{\s*checks\.push\(\[\s*'release-tools'/,
    'static-checks.mjs must gate release-tools strictly on ALAN_STATIC_CHECKS_SKIP_RELEASE_TOOLS !== "1"',
  );

  const qualitySrc = fs.readFileSync(path.join(repoRoot, 'scripts', 'check-quality.sh'), 'utf8');
  assert.match(
    qualitySrc,
    /^unset ALAN_STATIC_CHECKS_SKIP_RELEASE_TOOLS$/m,
    'check-quality.sh must unset ALAN_STATIC_CHECKS_SKIP_RELEASE_TOOLS before static-checks.mjs',
  );
  assert.match(
    qualitySrc,
    /quality-stamp\.mjs" capture --repo "\$ROOT" --out "\$stamp_start_file"/,
    'check-quality.sh must capture a clean startup snapshot before running checks',
  );
  assert.match(
    qualitySrc,
    /quality-stamp\.mjs" write --repo "\$ROOT" --expected-snapshot "\$stamp_start_file"/,
    'check-quality.sh must bind final stamp write to startup snapshot',
  );
  const wrapperBlock = /if \[\[ -z "\$\{RUSTC_WRAPPER\+x\}" && -z "\$\{CARGO_BUILD_RUSTC_WRAPPER\+x\}" \]\] && command -v sccache >\/dev\/null 2>&1; then\n\s+export RUSTC_WRAPPER="\$\(command -v sccache\)"\nfi/.exec(
    qualitySrc,
  );
  assert.ok(wrapperBlock, 'check-quality.sh must check +x before auto-enabling sccache');

  const optOut = spawnSync(
    '/bin/bash',
    ['-euo', 'pipefail', '-c', `${wrapperBlock[0]}\nprintf 'wrapper=<%s>\\n' "\${RUSTC_WRAPPER-UNSET}"`],
    { env: { ...cleanEnv, RUSTC_WRAPPER: '' }, encoding: 'utf8' },
  );
  assert.equal(optOut.status, 0, optOut.stderr);
  assert.equal(optOut.stdout.trim(), 'wrapper=<>', 'explicit RUSTC_WRAPPER="" must stay empty');
});
