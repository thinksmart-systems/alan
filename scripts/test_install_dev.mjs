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

function makeFakeBinary(dir, name, versionText, exitCode = 0, aboutExitCode = 0) {
  const filePath = path.join(dir, name);
  const body =
    `#!/usr/bin/env bash\n` +
    `if [[ "\${1:-}" == "--version" ]]; then\n` +
    `  printf '%s\\n' ${JSON.stringify(versionText)}\n` +
    `  exit ${exitCode}\n` +
    `fi\n` +
    // Mirror crates/os-host/src/installation.rs: reject retired argv[0] == alan-dev on subcommands.
    `base="$(basename -- "$0")"\n` +
    `if [[ "$base" == "alan-dev" || "$base" == "alan-os-host-dev" ]]; then\n` +
    `  printf 'Error: this executable name is retired; invoke alan\\n' >&2\n` +
    `  exit 1\n` +
    `fi\n` +
    `if [[ "\${1:-}" == "about" ]]; then\n` +
    `  printf 'ALAN(1) %s (argv0=%s)\\n' ${JSON.stringify(versionText)} "$base"\n` +
    `  exit ${aboutExitCode}\n` +
    `fi\n` +
    `printf 'argv0=%s argc=%d' "$base" "$#"\n` +
    `for arg in "$@"; do\n` +
    `  printf '|<%s>' "$arg"\n` +
    `done\n` +
    `printf '\\n'\n`;
  fs.writeFileSync(filePath, body, { mode: 0o755 });
  return filePath;
}

function makeEnv(homeDir, extra = {}) {
  const env = { ...process.env, HOME: homeDir };
  delete env.ALAN_DEV_BIN_DIR;
  delete env.ALAN_DEV_SOURCE;
  delete env.ALAN_DEV_PROFILE;
  delete env.ALAN_BUILD_LEASE;
  delete env.ALAN_BUILD_OWNER;
  delete env.CARGO_TARGET_DIR;
  delete env.CARGO_BUILD_TARGET;
  delete env.CARGO_BUILD_TARGET_DIR;
  delete env.CARGO_BUILD_BUILD_DIR;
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
  const tmp = fs.mkdtempSync(path.join(fs.realpathSync.native(os.tmpdir()), 'alan-install-dev-test-'));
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
  const backingBin = path.join(fx.binDir, '.alan-dev-libexec', 'alan');
  const provPath = path.join(fx.binDir, '.alan-dev-provenance.json');
  assert.equal(fs.existsSync(installedDev), true);
  assert.equal(fs.existsSync(backingBin), true);
  assert.equal(fs.existsSync(provPath), true);

  const devV1Bytes = fs.readFileSync(devV1);
  assert.deepEqual(fs.readFileSync(backingBin), devV1Bytes);
  const wrapperV1Bytes = fs.readFileSync(installedDev);
  const stat1 = fs.statSync(installedDev);
  const binStat1 = fs.statSync(backingBin);
  assert.notEqual(stat1.mode & 0o111, 0, 'alan-dev wrapper must be executable');
  assert.notEqual(binStat1.mode & 0o111, 0, 'backing .alan-dev-libexec/alan must be executable');

  // Verify subcommands, zero-arg invocation, argument preservation, and symlink invocation
  // execute the backing `alan` binary with argv[0] ending in `alan` (not retired `alan-dev`).
  const aboutRes = spawnSync(installedDev, ['about'], { encoding: 'utf8' });
  assert.equal(aboutRes.status, 0, aboutRes.stdout + aboutRes.stderr);
  assert.match(aboutRes.stdout, /ALAN\(1\) alan 0\.10\.0-dev\+aaa111 \(argv0=alan\)/);

  const subcmdRes = spawnSync(installedDev, ['host', 'list', '--json', '', 'two words'], { encoding: 'utf8' });
  assert.equal(subcmdRes.status, 0, subcmdRes.stdout + subcmdRes.stderr);
  assert.equal(subcmdRes.stdout.trim(), 'argv0=alan argc=5|<host>|<list>|<--json>|<>|<two words>');

  const zeroArgRes = spawnSync(installedDev, [], { encoding: 'utf8' });
  assert.equal(zeroArgRes.status, 0, zeroArgRes.stdout + zeroArgRes.stderr);
  assert.equal(zeroArgRes.stdout.trim(), 'argv0=alan argc=0');

  const symlinkPath = path.join(fx.tmp, 'my-alan-dev-link');
  fs.symlinkSync(installedDev, symlinkPath);
  const symlinkRes = spawnSync(symlinkPath, ['about'], { encoding: 'utf8' });
  assert.equal(symlinkRes.status, 0, symlinkRes.stdout + symlinkRes.stderr);
  assert.match(symlinkRes.stdout, /ALAN\(1\) alan 0\.10\.0-dev\+aaa111 \(argv0=alan\)/);

  const prov1 = JSON.parse(fs.readFileSync(provPath, 'utf8'));
  assert.equal(prov1.schema_version, 1);
  assert.equal(prov1.binary, 'alan-dev');
  assert.equal(prov1.version, 'alan 0.10.0-dev+aaa111');
  assert.equal(prov1.sha256, sha256(wrapperV1Bytes));
  assert.equal(prov1.binary_path, '.alan-dev-libexec/alan');
  assert.equal(prov1.binary_sha256, sha256(devV1Bytes));

  // Verify installed stable `alan` and its manifest are byte-for-byte untouched.
  assert.deepEqual(fs.readFileSync(fx.stableAlanPath), fx.stableAlanBytes);
  assert.deepEqual(fs.readFileSync(fx.manifestPath), fx.manifestBytes);

  // Atomic update to v2 via ALAN_DEV_SOURCE env var.
  const res2 = runInstaller([], makeEnv(fx.homeDir, { ALAN_DEV_SOURCE: devV2 }));
  assert.equal(res2.status, 0, res2.stdout + res2.stderr);

  const devV2Bytes = fs.readFileSync(devV2);
  assert.deepEqual(fs.readFileSync(backingBin), devV2Bytes);
  const wrapperV2Bytes = fs.readFileSync(installedDev);
  const stat2 = fs.statSync(installedDev);
  const binStat2 = fs.statSync(backingBin);
  assert.notEqual(stat2.ino, stat1.ino, 'atomic mv replacement should produce a fresh wrapper inode');
  assert.notEqual(binStat2.ino, binStat1.ino, 'atomic mv replacement should produce a fresh binary inode');

  const aboutV2Res = spawnSync(installedDev, ['about'], { encoding: 'utf8' });
  assert.equal(aboutV2Res.status, 0, aboutV2Res.stdout + aboutV2Res.stderr);
  assert.match(aboutV2Res.stdout, /ALAN\(1\) alan 0\.10\.0-dev\+bbb222 \(argv0=alan\)/);

  const prov2 = JSON.parse(fs.readFileSync(provPath, 'utf8'));
  assert.equal(prov2.version, 'alan 0.10.0-dev+bbb222');
  assert.equal(prov2.sha256, sha256(wrapperV2Bytes));
  assert.equal(prov2.binary_sha256, sha256(devV2Bytes));

  // No leftover staging directories and stable `alan` still untouched.
  const leftovers = fs.readdirSync(fx.binDir).filter((name) => name.startsWith('.alan-dev-stage.'));
  assert.deepEqual(leftovers, []);
  assert.deepEqual(fs.readFileSync(fx.stableAlanPath), fx.stableAlanBytes);
  assert.deepEqual(fs.readFileSync(fx.manifestPath), fx.manifestBytes);
});

test('fails closed when --binary is missing, non-executable, a directory, fails --version/about, or libexec path is invalid', (t) => {
  const fx = setupFixture(t);
  const goodDev = makeFakeBinary(fx.srcDir, 'alan-good', 'alan 0.10.0-dev+good');
  const seed = runInstaller(['--binary', goodDev], makeEnv(fx.homeDir));
  assert.equal(seed.status, 0, seed.stdout + seed.stderr);
  const installedDev = path.join(fx.binDir, 'alan-dev');
  const backingBin = path.join(fx.binDir, '.alan-dev-libexec', 'alan');
  const goodWrapperBytes = fs.readFileSync(installedDev);
  const goodBinBytes = fs.readFileSync(backingBin);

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

  // 5. Binary passing --version but failing subcommand smoke check (`about`) must fail closed
  const brokenSubcmd = makeFakeBinary(fx.srcDir, 'alan-broken-subcmd', 'alan 0.10.0-broken-subcmd', 0, 1);
  const resBrokenSubcmd = runInstaller(['--binary', brokenSubcmd], makeEnv(fx.homeDir));
  assert.notEqual(resBrokenSubcmd.status, 0);
  assert.match(resBrokenSubcmd.stderr, /subcommand smoke check/);

  // Existing working alan-dev, backing binary, and installed stable alan remain completely intact.
  assert.deepEqual(fs.readFileSync(installedDev), goodWrapperBytes);
  assert.deepEqual(fs.readFileSync(backingBin), goodBinBytes);
  assert.deepEqual(fs.readFileSync(fx.stableAlanPath), fx.stableAlanBytes);
  assert.deepEqual(fs.readFileSync(fx.manifestPath), fx.manifestBytes);
  const leftovers = fs.readdirSync(fx.binDir).filter((name) => name.startsWith('.alan-dev-stage.'));
  assert.deepEqual(leftovers, []);

  // 6. Symlink at .alan-dev-libexec must be refused fail-closed
  const badBinDir = path.join(fx.tmp, 'bad-libexec-bin');
  const outsideDir = path.join(fx.tmp, 'outside-dir');
  fs.mkdirSync(badBinDir, { recursive: true });
  fs.mkdirSync(outsideDir, { recursive: true });
  fs.symlinkSync(outsideDir, path.join(badBinDir, '.alan-dev-libexec'));
  const resBadLibexec = runInstaller(['--binary', goodDev, '--bin-dir', badBinDir], makeEnv(fx.homeDir));
  assert.notEqual(resBadLibexec.status, 0);
  assert.match(resBadLibexec.stderr, /non-directory libexec path/);
  assert.deepEqual(fs.readdirSync(outsideDir), []);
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
  assert.deepEqual(
    fs.readFileSync(path.join(customBinDir, '.alan-dev-libexec', 'alan')),
    fs.readFileSync(warmBin),
  );
  assert.deepEqual(fs.readFileSync(fx.stableAlanPath), fx.stableAlanBytes);
});

test('resolves configured Cargo target-dir via cargo metadata and installs exact built executable on --build', (t) => {
  const fx = setupFixture(t);
  const configuredTargetDir = path.join(fx.tmp, 'configured-output');
  const tripleBinDir = path.join(configuredTargetDir, 'aarch64-apple-darwin', 'debug');
  const staleDebugDir = path.join(configuredTargetDir, 'debug');
  const customBinDir = path.join(fx.tmp, 'custom-bin');
  const fakeToolsDir = path.join(fx.tmp, 'fake-tools');
  const cargoLog = path.join(fx.tmp, 'cargo-args.log');
  fs.mkdirSync(tripleBinDir, { recursive: true });
  fs.mkdirSync(staleDebugDir, { recursive: true });
  fs.mkdirSync(fakeToolsDir, { recursive: true });

  const staleBin = makeFakeBinary(staleDebugDir, 'alan', 'alan 0.0.1-stale');
  const builtBin = makeFakeBinary(tripleBinDir, 'alan', 'alan 0.10.0-dev+built-json');

  const metaJson = JSON.stringify({ target_directory: configuredTargetDir });
  const artifactJson = JSON.stringify({
    reason: 'compiler-artifact',
    target: { name: 'alan', kind: ['bin'] },
    executable: builtBin,
  });
  const stubCargo = path.join(fakeToolsDir, 'cargo');
  fs.writeFileSync(
    stubCargo,
    `#!/usr/bin/env bash\n` +
      `set -euo pipefail\n` +
      `printf '%s\\n' "$*" >> ${JSON.stringify(cargoLog)}\n` +
      `if [[ "\${1:-}" == "metadata" ]]; then\n` +
      `  printf '%s\\n' ${JSON.stringify(metaJson)}\n` +
      `  exit 0\n` +
      `fi\n` +
      `if [[ "\${1:-}" == "build" ]]; then\n` +
      `  printf '%s\\n' ${JSON.stringify(artifactJson)}\n` +
      `  exit 0\n` +
      `fi\n` +
      `exit 1\n`,
    { mode: 0o755 },
  );

  const env = makeEnv(fx.homeDir, {
    ALAN_DEV_BIN_DIR: customBinDir,
    PATH: `${fakeToolsDir}:${process.env.PATH || ''}`,
  });

  // 1. Without --build, warm binary from cargo metadata target_directory/debug/alan is reused.
  const warmRes = runInstaller([], env);
  assert.equal(warmRes.status, 0, warmRes.stdout + warmRes.stderr);
  assert.deepEqual(
    fs.readFileSync(path.join(customBinDir, '.alan-dev-libexec', 'alan')),
    fs.readFileSync(staleBin),
  );

  // 2. With --build, --target-dir is passed consistently and exact JSON-reported executable is installed (not stale debug/alan).
  const buildRes = runInstaller(['--build'], env);
  assert.equal(buildRes.status, 0, buildRes.stdout + buildRes.stderr);
  assert.deepEqual(
    fs.readFileSync(path.join(customBinDir, '.alan-dev-libexec', 'alan')),
    fs.readFileSync(builtBin),
  );
  const logged = fs.readFileSync(cargoLog, 'utf8');
  assert.match(logged, new RegExp(`--target-dir ${configuredTargetDir.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}`));
  assert.match(logged, /--message-format=json-render-diagnostics/);
});

test('subsequent stable scripts/install-cli.sh upgrade succeeds and preserves managed alan-dev', (t) => {
  const fx = setupFixture(t);
  const stableInstaller = path.join(repoRoot, 'scripts', 'install-cli.sh');
  const devBin = makeFakeBinary(fx.srcDir, 'alan-dev-src', 'alan 0.10.0-dev+compat');
  const stableV2 = makeFakeBinary(fx.srcDir, 'alan-stable-v2', 'alan 0.9.1-stable');

  // 1. Install alan-dev alongside stable alan.
  const devRes = runInstaller(['--binary', devBin], makeEnv(fx.homeDir));
  assert.equal(devRes.status, 0, devRes.stdout + devRes.stderr);

  const installedDev = path.join(fx.binDir, 'alan-dev');
  const backingBin = path.join(fx.binDir, '.alan-dev-libexec', 'alan');
  const provPath = path.join(fx.binDir, '.alan-dev-provenance.json');
  const devBytesBefore = fs.readFileSync(installedDev);
  const backingBinBefore = fs.readFileSync(backingBin);
  const provBytesBefore = fs.readFileSync(provPath);

  // 2. Run stable install-cli.sh upgrade in the same bin dir; must succeed and preserve alan-dev.
  // Keep real HOME so cargo/rustup shims resolve during build_artifacts lease metadata lookup;
  // ALAN_CLI_INSTALL_DIR confines install-cli.sh strictly to the temporary binDir.
  const stableUpgradeEnv = makeEnv(process.env.HOME || fx.homeDir, {
    ALAN_CLI_INSTALL_DIR: fx.binDir,
    ALAN_SKIP_BUILD: '1',
    ALAN_CLI_SOURCE: stableV2,
    ALAN_STANDALONE_TARGET_DIR: path.join(fx.tmp, 'standalone-target'),
  });
  const stableRes = spawnSync('bash', [stableInstaller], {
    cwd: repoRoot,
    env: stableUpgradeEnv,
    encoding: 'utf8',
  });
  assert.equal(stableRes.status, 0, stableRes.stdout + stableRes.stderr);
  assert.deepEqual(fs.readFileSync(fx.stableAlanPath), fs.readFileSync(stableV2));
  assert.deepEqual(fs.readFileSync(installedDev), devBytesBefore);
  assert.deepEqual(fs.readFileSync(backingBin), backingBinBefore);
  assert.deepEqual(fs.readFileSync(provPath), provBytesBefore);

  // 3. If alan-dev is tampered with after install-dev, stable install-cli.sh still fails closed.
  fs.appendFileSync(installedDev, '# tampered\n');
  const tamperedRes = spawnSync('bash', [stableInstaller], {
    cwd: repoRoot,
    env: stableUpgradeEnv,
    encoding: 'utf8',
  });
  assert.notEqual(tamperedRes.status, 0, 'tampered alan-dev must fail closed in install-cli.sh');
  assert.match(tamperedRes.stderr, /alan-dev/);
});

test('install-dev migrates matching legacy .alan-cli-manifest-dev so stable upgrades stay unblocked', (t) => {
  const fx = setupFixture(t);
  const stableInstaller = path.join(repoRoot, 'scripts', 'install-cli.sh');
  const legacyDev = makeFakeBinary(fx.binDir, 'alan-dev', 'alan 0.8.0-legacy-dev');
  const legacyManifest = path.join(fx.binDir, '.alan-cli-manifest-dev');
  fs.writeFileSync(legacyManifest, `alan-dev|${sha256(fs.readFileSync(legacyDev))}\n`, 'utf8');

  const newDev = makeFakeBinary(fx.srcDir, 'alan-dev-new', 'alan 0.10.0-dev+migrated');
  const stableV2 = makeFakeBinary(fx.srcDir, 'alan-stable-v2', 'alan 0.9.2-stable');

  const devRes = runInstaller(['--binary', newDev], makeEnv(fx.homeDir));
  assert.equal(devRes.status, 0, devRes.stdout + devRes.stderr);
  assert.equal(fs.existsSync(legacyManifest), false, 'legacy manifest-dev should be retired');
  const backingBin = path.join(fx.binDir, '.alan-dev-libexec', 'alan');
  assert.deepEqual(fs.readFileSync(backingBin), fs.readFileSync(newDev));
  const aboutRes = spawnSync(path.join(fx.binDir, 'alan-dev'), ['about'], { encoding: 'utf8' });
  assert.equal(aboutRes.status, 0, aboutRes.stdout + aboutRes.stderr);
  assert.match(aboutRes.stdout, /ALAN\(1\) alan 0\.10\.0-dev\+migrated \(argv0=alan\)/);

  const stableRes = spawnSync('bash', [stableInstaller], {
    cwd: repoRoot,
    env: makeEnv(process.env.HOME || fx.homeDir, {
      ALAN_CLI_INSTALL_DIR: fx.binDir,
      ALAN_SKIP_BUILD: '1',
      ALAN_CLI_SOURCE: stableV2,
      ALAN_STANDALONE_TARGET_DIR: path.join(fx.tmp, 'standalone-target'),
    }),
    encoding: 'utf8',
  });
  assert.equal(stableRes.status, 0, stableRes.stdout + stableRes.stderr);
  assert.deepEqual(fs.readFileSync(fx.stableAlanPath), fs.readFileSync(stableV2));
  assert.deepEqual(fs.readFileSync(backingBin), fs.readFileSync(newDev));
});

test('wrapper supports bare PATH lookup, spaces in bin dir, seamless direct-binary upgrade, and fails closed on symlinked backing binary', (t) => {
  const fx = setupFixture(t);
  const spacedBinDir = path.join(fx.tmp, 'bin with spaces');
  fs.mkdirSync(spacedBinDir, { recursive: true });

  // Simulate an older direct-binary alan-dev install (no .alan-dev-libexec yet).
  const oldDirect = makeFakeBinary(spacedBinDir, 'alan-dev', 'alan 0.10.0-old-direct');
  fs.writeFileSync(
    path.join(spacedBinDir, '.alan-dev-provenance.json'),
    JSON.stringify({
      schema_version: 1,
      binary: 'alan-dev',
      version: 'alan 0.10.0-old-direct',
      sha256: sha256(fs.readFileSync(oldDirect)),
    }) + '\n',
    'utf8',
  );

  const freshDev = makeFakeBinary(fx.srcDir, 'alan-fresh', 'alan 0.10.0-dev+spaced');
  const upgradeRes = runInstaller(['--binary', freshDev, '--bin-dir', spacedBinDir], makeEnv(fx.homeDir));
  assert.equal(upgradeRes.status, 0, upgradeRes.stdout + upgradeRes.stderr);

  // Bare PATH invocation (`alan-dev about`) inside a directory with spaces.
  const pathRes = spawnSync('alan-dev', ['about'], {
    env: { ...process.env, PATH: `${spacedBinDir}:${process.env.PATH || ''}` },
    encoding: 'utf8',
  });
  assert.equal(pathRes.status, 0, pathRes.stdout + pathRes.stderr);
  assert.match(pathRes.stdout, /ALAN\(1\) alan 0\.10\.0-dev\+spaced \(argv0=alan\)/);

  // Wrapper refuses a symlinked backing binary fail-closed.
  const backingBin = path.join(spacedBinDir, '.alan-dev-libexec', 'alan');
  fs.unlinkSync(backingBin);
  fs.symlinkSync(freshDev, backingBin);
  const tamperedRes = spawnSync(path.join(spacedBinDir, 'alan-dev'), ['about'], { encoding: 'utf8' });
  assert.notEqual(tamperedRes.status, 0, 'wrapper must reject symlinked backing binary');
  assert.match(tamperedRes.stderr, /backing binary is missing or invalid/);
});
