// Cargo path resolution and installer selection without a product build.
import { test, beforeEach, afterEach } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { execFileSync, spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

let root, repo, env;
beforeEach(() => {
  root = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), 'alan-build-output-')));
  repo = root + '/checkout';
  env = Object.fromEntries(
    Object.entries(process.env).filter(([name]) => !/^(CARGO_|ALAN_|GIT_|BASH_ENV$|ENV$)/.test(name)),
  );
  if (fs.existsSync(os.homedir() + '/.cargo/bin/cargo'))
    env.PATH = os.homedir() + '/.cargo/bin:' + env.PATH;
  env.ALAN_CLI_INSTALL_DIR = root + '/bin';
  execFileSync('git', ['init', '-q', repo], { env });
  fs.mkdirSync(repo + '/scripts');
  for (const name of [
    'cargo-cli-output.sh',
    'install-cli.sh',
    'uninstall-cli.sh',
    'install-ownership.sh',
    'assemble-cli-release.sh',
    'test-standalone-cli-distribution.sh',
    'build_artifacts.mjs',
    'build_fs.mjs',
    'service_scratch.mjs',
    'build_lock.rs',
  ]) {
    fs.copyFileSync(fileURLToPath(new URL(name, import.meta.url)), repo + '/scripts/' + name);
  }
  fs.writeFileSync(
    repo + '/Cargo.toml',
    '[package]\nname = "output-fixture"\nversion = "0.1.0"\n' +
      '[workspace]\n[[bin]]\nname = "alan"\npath = "main.rs"\n',
  );
  fs.writeFileSync(repo + '/main.rs', 'fn main() {}\n');
});
afterEach(() => fs.rmSync(root, { recursive: true, force: true }));

function shell(script, extra = {}) {
  return spawnSync('bash', ['-euo', 'pipefail', '-c', script], {
    cwd: repo,
    env: { ...env, ...extra },
    encoding: 'utf8',
  });
}
function mockCargo() {
  fs.mkdirSync(root + '/tools');
  fs.writeFileSync(
    root + '/tools/cargo',
    `#!/usr/bin/env node
const fs = require('node:fs');
const args = process.argv.slice(2);
const root = process.env.TEST_CARGO_FIXTURE_ROOT;
if (args[0] === 'metadata') {
  console.log(JSON.stringify({target_directory: process.env.CARGO_TARGET_DIR || root + '/shared-output'}));
} else if (args[0] === 'build') {
  fs.writeFileSync(root + '/build-args.json', JSON.stringify(args));
  if (process.env.TEST_BUILD_FAIL) process.exit(1);
  const dir = args[args.indexOf('--target-dir') + 1] + '/configured-triple/debug';
  fs.mkdirSync(dir, {recursive:true});
  fs.writeFileSync(dir+'/alan', '#!/bin/sh\\necho current-build\\n', {mode:0o755});
  console.log(JSON.stringify({reason:'compiler-artifact', target:{name:'alan', kind:['bin']}, executable:dir+'/alan'}));
} else process.exit(2);`,
    { mode: 0o755 },
  );
  env.PATH = root + '/tools:' + env.PATH;
  env.TEST_CARGO_FIXTURE_ROOT = root;
}

test('Cargo config and explicit output are resolved', () => {
  fs.mkdirSync(repo + '/.cargo');
  const configured = root + '/configured output';
  fs.writeFileSync(
    repo + '/.cargo/config.toml',
    '[build]\ntarget-dir = ' + JSON.stringify(configured) + '\n',
  );
  const command = 'source scripts/cargo-cli-output.sh; alan_cli_target_dir "$PWD"';
  const first = shell(command);
  assert.equal(first.status, 0, first.stderr);
  assert.equal(first.stdout.trim(), configured);
  const second = shell(command, { ALAN_STANDALONE_TARGET_DIR: 'selected output' });
  assert.equal(second.status, 0, second.stderr);
  assert.equal(second.stdout.trim(), repo + '/selected output');
});

test('installer uses reported artifact instead of a guessed path', () => {
  mockCargo();
  const initial = shell('node scripts/build_artifacts.mjs run -- true');
  assert.equal(initial.status, 0, initial.stderr);
  const stale = root + '/shared-output/release/alan';
  fs.mkdirSync(path.dirname(stale), { recursive: true });
  fs.writeFileSync(stale, '#!/bin/sh\necho stale-build\n', { mode: 0o755 });
  const result = shell('bash scripts/install-cli.sh');
  assert.equal(result.status, 0, result.stderr);
  assert.match(fs.readFileSync(root + '/bin/alan', 'utf8'), /current-build/);
  const args = JSON.parse(fs.readFileSync(root + '/build-args.json'));
  assert.equal(args[args.indexOf('--target-dir') + 1], root + '/shared-output');
  assert.equal(args[args.indexOf('--manifest-path') + 1], repo + '/Cargo.toml');
  assert(!fs.existsSync(repo + '/target/standalone-release'));
});

test('failed build cannot install stale artifacts', () => {
  mockCargo();
  const result = shell('bash scripts/install-cli.sh', { TEST_BUILD_FAIL: '1' });
  assert.notEqual(result.status, 0);
  assert(!fs.existsSync(root + '/bin/alan'));
});

test('skipping build requires explicit verified source', () => {
  mockCargo();
  const result = shell('bash scripts/install-cli.sh', { ALAN_SKIP_BUILD: '1' });
  assert.notEqual(result.status, 0);
  assert.match(result.stderr, /ALAN_CLI_SOURCE/);
  assert(!fs.existsSync(root + '/bin/alan'));
});

test('distribution contract with reported build artifacts', () => {
  mockCargo();
  const result = shell('bash scripts/test-standalone-cli-distribution.sh', {
    ALAN_RELEASE_VERSION: 'fixture',
    ALAN_TARGET: 'configured-triple',
  });
  assert.equal(result.status, 0, result.stdout + result.stderr);
  assert.match(result.stdout, /Standalone CLI distribution checks passed/);
  const args = JSON.parse(fs.readFileSync(root + '/build-args.json'));
  assert(args.includes('--release'));
  assert.equal(args[args.indexOf('--target') + 1], 'configured-triple');
});

test('host variant unifies alan-terminal-ui features only when crates/tui exists', () => {
  mockCargo();
  const withoutTui = shell('bash scripts/assemble-cli-release.sh --variant host', {
    ALAN_RELEASE_VERSION: '0.1.16-beta.1',
    ALAN_TARGET: 'configured-triple',
    ALAN_RELEASE_OUT_DIR: root + '/out-no-tui',
  });
  assert.equal(withoutTui.status, 0, withoutTui.stdout + withoutTui.stderr);
  const argsNoTui = JSON.parse(fs.readFileSync(root + '/build-args.json'));
  assert(argsNoTui.includes('--no-default-features'));
  assert(!argsNoTui.includes('alan-terminal-ui'));

  fs.mkdirSync(repo + '/crates/tui', { recursive: true });
  fs.writeFileSync(repo + '/crates/tui/Cargo.toml', '[package]\nname = "alan-terminal-ui"\nversion = "0.1.0"\n');
  const withTui = shell('bash scripts/assemble-cli-release.sh --variant host', {
    ALAN_RELEASE_VERSION: '0.1.16-beta.1',
    ALAN_TARGET: 'configured-triple',
    ALAN_RELEASE_OUT_DIR: root + '/out-with-tui',
  });
  assert.equal(withTui.status, 0, withTui.stdout + withTui.stderr);
  const argsWithTui = JSON.parse(fs.readFileSync(root + '/build-args.json'));
  assert(argsWithTui.includes('--no-default-features'));
  assert.equal(argsWithTui[argsWithTui.lastIndexOf('-p') + 1], 'alan-terminal-ui');
});
