// Run the staged, fast or full quality gate, collecting all failures.
import { spawn } from 'node:child_process';
import { readdirSync } from 'node:fs';
import { availableParallelism } from 'node:os';
const hook = process.argv[2] === 'staged';
const checks = [
  ['runtime-dependencies', process.execPath, 'scripts/check-no-python.mjs'],
  ['source-size', 'scripts/check-rust-source-size.sh'],
  ['arch', 'scripts/check-rust-architecture.sh'],
  ['host-boundaries', 'scripts/check-host-source-boundaries.sh'],
  ['openspec-surface', 'bash', 'scripts/check-openspec-current-surfaces.sh'],
];
const requiredScriptTests = [
  'test_alan_os_deploy.mjs',
  'test_blind_review.mjs',
  'test_ci_workflow_guards.mjs',
  'test_install_dev.mjs',
  'test_merge_queue.mjs',
  'test_pre_push_scope.mjs',
  'test_verify_changed.mjs',
];
if (hook) checks.push(['fmt', 'cargo', 'fmt', '--all', '--', '--check']);
else if (process.argv[2] === 'fast') {
  checks.push(
    ['ast-check', 'just', 'ast-check'],
    ['dead-exports', process.execPath, 'scripts/check-dead-exports.mjs'],
  );
} else {
  checks.push(
    ['governance', 'scripts/test-governance-scripts.sh'],
    ['dead-exports', process.execPath, 'scripts/check-dead-exports.mjs'],
  );
  if (process.env.ALAN_STATIC_CHECKS_SKIP_RELEASE_TOOLS !== '1') {
    checks.push([
      'release-tools',
      'cargo',
      'test',
      '--locked',
      '--manifest-path',
      'scripts/release-tools/Cargo.toml',
    ]);
  }
  const discoveredScriptTests = new Set();
  for (const directory of ['scripts', 'scripts/harness']) {
    for (const file of readdirSync(directory).sort()) {
      if (/^test[_-].*\.mjs$/.test(file)) {
        if (directory === 'scripts') discoveredScriptTests.add(file);
        checks.push([file, process.execPath, directory + '/' + file]);
      }
    }
  }
  const missing = requiredScriptTests.filter((file) => !discoveredScriptTests.has(file));
  if (missing.length) {
    console.error('Missing required script test suite(s) under scripts/: ' + missing.join(', '));
    process.exit(1);
  }
}
async function worker() {
  while (checks.length) {
    const [name, cmd, ...args] = checks.shift();
    const child = spawn(cmd, args, { stdio: ['ignore', 'pipe', 'pipe'] });
    let log = '';
    for (const stream of [child.stdout, child.stderr])
      stream.setEncoding('utf8').on('data', (s) => (log += s));
    child.on('error', (err) => (log += err.message));
    const result = await new Promise((resolve) =>
      child.on('close', (rc, signal) => resolve(rc ?? signal)),
    );
    if (result !== 0) {
      console.error('=== FAILED: ' + name + ' (exit ' + result + ') ===\n' + log);
      process.exitCode = 1;
    }
  }
}
const count = checks.length;
await Promise.all(
  Array.from(
    {
      length: process.argv[2] === 'fast' ? count : Math.min(count, Math.max(4, availableParallelism())),
    },
    worker,
  ),
);
if (!process.exitCode) console.log('Parallel checks passed (' + count + ' suites).');
