import { test } from 'node:test';
import assert from 'node:assert/strict';
import crypto from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const repoRoot = fileURLToPath(new URL('../', import.meta.url));
const installerScript = path.join(repoRoot, 'scripts', 'install-dev-cli.sh');

function sha256(buf) {
  return crypto.createHash('sha256').update(buf).digest('hex');
}

function makeFakeBinary(dir, name, versionText, exitCode = 0) {
  const filePath = path.join(dir, name);
  const body =
    `#!/usr/bin/env bash\n` +
    `if [[ "\${1:-}" == "--version" ]]; then\n` +
    `  printf '%s\\n' ${JSON.stringify(versionText)}\n` +
    `  exit ${exitCode}\n` +
    `fi\n` +
    `printf 'fake %s\\n' ${JSON.stringify(versionText)}\n`;
  fs.writeFileSync(filePath, body, { mode: 0o755 });
  return filePath;
}

function makeEnv(homeDir, extra = {}) {
  const env = { ...process.env, HOME: homeDir };
  delete env.ALAN_DEV_BIN_DIR;
  delete env.ALAN_DEV_SOURCE;
  delete env.ALAN_DEV_PROFILE;
  delete env.CARGO_TARGET_DIR;
  delete env.CARGO_BUILD_TARGET;
  return { ...env, ...extra };
}

function runInstaller(args, env) {
  return spawnSync('bash', [installerScript, ...args], {
    cwd: repoRoot,
    env,
    encoding: 'utf8',
  });
}

function setupFixture(t) {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'alan-install-dev-test-'));
  t.after(() => fs.rmSync(tmp, { recursive: true, force: true }));
  const homeDir = path.join(tmp, 'home');
  const binDir = path.join(homeDir, '.local', 'bin');
  const srcDir = path.join(tmp, 'src');
  fs.mkdirSync(binDir, { recursive: true });
  fs.mkdirSync(srcDir, { recursive: true });

  const stableAlanPath = makeFakeBinary(binDir, 'alan', 'alan 0.9.0-stable');
  const stableAlanBytes = fs.readFileSync(stableAlanPath);
  const manifestPath = path.join(binDir, '.alan-cli-manifest');
  const manifestBytes = Buffer.from(`alan|${sha256(stableAlanBytes)}\n`, 'utf8');
  fs.writeFileSync(manifestPath, manifestBytes);

  return { tmp, homeDir, binDir, srcDir, stableAlanPath, stableAlanBytes, manifestPath, manifestBytes };
}

test('installs and atomically updates alan-dev while leaving installed alan byte-for-byte untouched', (t) => {
  const fx = setupFixture(t);
  const devV1 = makeFakeBinary(fx.srcDir, 'alan-dev-v1', 'alan 0.10.0-dev+aaa111');
  const devV2 = makeFakeBinary(fx.srcDir, 'alan-dev-v2', 'alan 0.10.0-dev+bbb222');

  const res1 = runInstaller(['--binary', devV1], makeEnv(fx.homeDir));
  assert.equal(res1.status, 0, res1.stdout + res1.stderr);

  const installedDev = path.join(fx.binDir, 'alan-dev');
  const provPath = path.join(fx.binDir, '.alan-dev-provenance.json');
  assert.equal(fs.existsSync(installedDev), true);
  assert.equal(fs.existsSync(provPath), true);

  const devV1Bytes = fs.readFileSync(devV1);
  assert.deepEqual(fs.readFileSync(installedDev), devV1Bytes);
  const stat1 = fs.statSync(installedDev);
  assert.notEqual(stat1.mode & 0o111, 0, 'alan-dev must be executable');

  const prov1 = JSON.parse(fs.readFileSync(provPath, 'utf8'));
  assert.equal(prov1.schema_version, 1);
  assert.equal(prov1.binary, 'alan-dev');
  assert.equal(prov1.version, 'alan 0.10.0-dev+aaa111');
  assert.equal(prov1.sha256, sha256(devV1Bytes));

  // Verify installed stable `alan` and its manifest are byte-for-byte untouched.
  assert.deepEqual(fs.readFileSync(fx.stableAlanPath), fx.stableAlanBytes);
  assert.deepEqual(fs.readFileSync(fx.manifestPath), fx.manifestBytes);

  // Atomic update to v2 via ALAN_DEV_SOURCE env var.
  const res2 = runInstaller([], makeEnv(fx.homeDir, { ALAN_DEV_SOURCE: devV2 }));
  assert.equal(res2.status, 0, res2.stdout + res2.stderr);

  const devV2Bytes = fs.readFileSync(devV2);
  assert.deepEqual(fs.readFileSync(installedDev), devV2Bytes);
  const stat2 = fs.statSync(installedDev);
  assert.notEqual(stat2.ino, stat1.ino, 'atomic mv replacement should produce a fresh inode');

  const prov2 = JSON.parse(fs.readFileSync(provPath, 'utf8'));
  assert.equal(prov2.version, 'alan 0.10.0-dev+bbb222');
  assert.equal(prov2.sha256, sha256(devV2Bytes));

  // No leftover staging directories and stable `alan` still untouched.
  const leftovers = fs.readdirSync(fx.binDir).filter((name) => name.startsWith('.alan-dev-stage.'));
  assert.deepEqual(leftovers, []);
  assert.deepEqual(fs.readFileSync(fx.stableAlanPath), fx.stableAlanBytes);
  assert.deepEqual(fs.readFileSync(fx.manifestPath), fx.manifestBytes);
});

test('fails closed when --binary is missing, non-executable, a directory, or fails --version', (t) => {
  const fx = setupFixture(t);
  const goodDev = makeFakeBinary(fx.srcDir, 'alan-good', 'alan 0.10.0-dev+good');
  const seed = runInstaller(['--binary', goodDev], makeEnv(fx.homeDir));
  assert.equal(seed.status, 0, seed.stdout + seed.stderr);
  const installedDev = path.join(fx.binDir, 'alan-dev');
  const goodBytes = fs.readFileSync(installedDev);

  // 1. Missing binary
  const missing = runInstaller(['--binary', path.join(fx.srcDir, 'does-not-exist')], makeEnv(fx.homeDir));
  assert.notEqual(missing.status, 0);
  assert.match(missing.stderr, /does not exist/);

  // 2. Non-executable file
  const nonExec = path.join(fx.srcDir, 'non-exec');
  fs.writeFileSync(nonExec, '#!/usr/bin/env bash\necho hi\n', { mode: 0o644 });
  const resNonExec = runInstaller(['--binary', nonExec], makeEnv(fx.homeDir));
  assert.notEqual(resNonExec.status, 0);
  assert.match(resNonExec.stderr, /not executable/);

  // 3. Directory passed as --binary
  const resDir = runInstaller(['--binary', fx.srcDir], makeEnv(fx.homeDir));
  assert.notEqual(resDir.status, 0);
  assert.match(resDir.stderr, /not a regular file/);

  // 4. Binary failing --version smoke check must fail before replacing existing alan-dev
  const broken = makeFakeBinary(fx.srcDir, 'alan-broken', 'crash', 1);
  const resBroken = runInstaller(['--binary', broken], makeEnv(fx.homeDir));
  assert.notEqual(resBroken.status, 0);
  assert.match(resBroken.stderr, /--version smoke check/);

  // Existing working alan-dev and installed stable alan remain completely intact.
  assert.deepEqual(fs.readFileSync(installedDev), goodBytes);
  assert.deepEqual(fs.readFileSync(fx.stableAlanPath), fx.stableAlanBytes);
  assert.deepEqual(fs.readFileSync(fx.manifestPath), fx.manifestBytes);
  const leftovers = fs.readdirSync(fx.binDir).filter((name) => name.startsWith('.alan-dev-stage.'));
  assert.deepEqual(leftovers, []);
});

test('reuses warm CARGO_TARGET_DIR/debug/alan without invoking cargo and respects ALAN_DEV_BIN_DIR', (t) => {
  const fx = setupFixture(t);
  const warmTargetDir = path.join(fx.tmp, 'target');
  const warmDebugDir = path.join(warmTargetDir, 'debug');
  const customBinDir = path.join(fx.tmp, 'custom-bin');
  const fakeToolsDir = path.join(fx.tmp, 'fake-tools');
  fs.mkdirSync(warmDebugDir, { recursive: true });
  fs.mkdirSync(fakeToolsDir, { recursive: true });

  const warmBin = makeFakeBinary(warmDebugDir, 'alan', 'alan 0.10.0-warm');
  // Stub cargo to fail if invoked, proving warm target/debug/alan is reused directly.
  const stubCargo = path.join(fakeToolsDir, 'cargo');
  fs.writeFileSync(stubCargo, '#!/usr/bin/env bash\necho "cargo should not run" >&2\nexit 99\n', {
    mode: 0o755,
  });

  const env = makeEnv(fx.homeDir, {
    CARGO_TARGET_DIR: warmTargetDir,
    ALAN_DEV_BIN_DIR: customBinDir,
    PATH: `${fakeToolsDir}:${process.env.PATH || ''}`,
  });

  const res = runInstaller([], env);
  assert.equal(res.status, 0, res.stdout + res.stderr);
  assert.deepEqual(fs.readFileSync(path.join(customBinDir, 'alan-dev')), fs.readFileSync(warmBin));
  assert.deepEqual(fs.readFileSync(fx.stableAlanPath), fx.stableAlanBytes);
});
