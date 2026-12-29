#!/usr/bin/env node
// Select changed crates and their transitive reverse dependencies. Global
// configuration changes escalate to both standalone apps and the workspace.
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { parseArgs } from 'node:util';
import { spawn, spawnSync } from 'node:child_process';

const globalFiles = new Set([
  'Cargo.toml',
  'Cargo.lock',
  'rust-toolchain.toml',
  'clippy.toml',
  'rustfmt.toml',
  'deny.toml',
  'justfile',
]);
const gitOverrides = [
  'GIT_DIR',
  'GIT_WORK_TREE',
  'GIT_INDEX_FILE',
  'GIT_COMMON_DIR',
  'GIT_OBJECT_DIRECTORY',
  'GIT_ALTERNATE_OBJECT_DIRECTORIES',
  'GIT_PREFIX',
];

function stripAnsi(text) {
  return String(text || '').replace(/\x1b\[[0-9;]*[A-Za-z]/g, '');
}

function isRustSourceOrManifest(file) {
  if (!file.startsWith('crates/') && !file.startsWith('apps/')) return false;
  const base = path.posix.basename(file);
  return file.endsWith('.rs') || base === 'Cargo.toml' || base === 'Cargo.lock';
}

function capture(root, command, args, optional = false) {
  const env = { ...process.env };
  if (command === 'git') for (const key of gitOverrides) delete env[key];
  const result = spawnSync(command, args, {
    cwd: root,
    env,
    encoding: 'utf8',
    maxBuffer: 64 * 1024 ** 2,
  });
  if (result.error) throw result.error;
  if (result.status === 0) return result.stdout;
  if (!optional) throw new Error(result.stderr || command + ' failed');
}

export function loadWorkspaceGraph(root) {
  const args = ['metadata', '--locked', '--no-deps', '--format-version', '1'];
  const meta = JSON.parse(
    capture(root, 'cargo', [...args, '--offline'], true) ?? capture(root, 'cargo', args),
  );
  const members = new Set(meta.workspace_members);
  const packages = meta.packages.filter((pkg) => members.has(pkg.id));
  const dirs = new Map();
  const reverse = new Map(packages.map((pkg) => [pkg.name, new Set()]));
  const realRoot = fs.realpathSync.native(root);
  for (const pkg of packages) {
    const dir = path.relative(realRoot, path.dirname(fs.realpathSync.native(pkg.manifest_path)));
    if (dir.startsWith('../')) throw new Error('workspace member outside repository: ' + dir);
    dirs.set(pkg.name, dir.replaceAll('\\', '/'));
    for (const dep of pkg.dependencies) {
      if (dep.name !== pkg.name) reverse.get(dep.name)?.add(pkg.name);
    }
  }
  return { dirs, reverse };
}

export function classifyChangedFiles(files, { dirs, reverse }, { exists } = {}) {
  let full = false,
    gui = false,
    ios = false;
  const direct = new Set();
  const unmapped = new Set();
  const deletedUnmapped = new Set();
  const ordered = [...dirs].sort((a, b) => b[1].length - a[1].length);
  for (const raw of files) {
    const file = raw.replaceAll('\\', '/').replace(/^(?:\.\/)+/, '');
    if (globalFiles.has(file) || file.startsWith('.cargo/') || file.startsWith('.config/'))
      full = gui = ios = true;
    else if (file.startsWith('apps/alan-gui/')) gui = true;
    else if (file.startsWith('apps/alan-ios/')) ios = true;
    else {
      const match = ordered.find(([, dir]) => file.startsWith(dir + '/'));
      if (match) direct.add(match[0]);
      else if (isRustSourceOrManifest(file)) {
        if (exists && !exists(file)) deletedUnmapped.add(file);
        else unmapped.add(file);
      }
    }
  }
  // Set iteration includes newly appended entries and visits each exactly once.
  const affected = new Set(direct);
  for (const name of affected) {
    for (const dep of reverse.get(name) ?? []) affected.add(dep);
  }
  // Deleting Rust files outside current workspace members (e.g. crate retirement)
  // escalates to a full-workspace verification if nothing else was already triggered.
  if (deletedUnmapped.size > 0 && !full && affected.size === 0 && !gui && !ios) {
    full = gui = ios = true;
  }
  if (['alan-ap', 'alan-shell', 'alan-agent-protocol'].some((name) => affected.has(name)))
    gui = ios = true;
  return {
    full_workspace: full,
    direct_crates: [...direct].sort(),
    affected_crates: [...affected].sort(),
    check_gui: gui,
    check_ios: ios,
    unmapped_rust_paths: [...unmapped].sort(),
  };
}

export function assertZeroWorkPlan(plan) {
  if (plan.unmapped_rust_paths?.length) {
    throw new Error(
      'zero-work guard failed: Rust path(s) under crates/ or apps/ did not map to any verification target: ' +
        plan.unmapped_rust_paths.join(', '),
    );
  }
}

export function buildTestCommandArgs({ hasNextest, flags }) {
  return hasNextest
    ? ['nextest', 'run', '--locked', '--no-tests=fail', ...flags]
    : ['test', '--locked', ...flags];
}

export function parseExecutedTestCount(output, runner) {
  const clean = stripAnsi(output);
  if (runner === 'nextest') {
    const matches = [...clean.matchAll(/\bSummary\s+\[[^\]]+\]\s+(\d+)\s+tests?\s+run:/g)];
    if (!matches.length) return { matched: false, executed: 0 };
    const executed = matches.reduce((sum, m) => sum + Number(m[1]), 0);
    return { matched: true, executed };
  }
  if (runner === 'cargo-test') {
    const matches = [
      ...clean.matchAll(/\btest result:\s+\S+\.\s+(\d+)\s+passed;\s+(\d+)\s+failed;\s+(\d+)\s+ignored;/g),
    ];
    if (!matches.length) return { matched: false, executed: 0 };
    const executed = matches.reduce((sum, m) => sum + Number(m[1]) + Number(m[2]), 0);
    return { matched: true, executed };
  }
  throw new Error('unsupported test runner: ' + runner);
}

export function assertNonZeroTestsExecuted({ label, runner, output }) {
  const { matched, executed } = parseExecutedTestCount(output, runner);
  if (!matched) {
    throw new Error(
      `zero-work guard failed for tests (${label}): could not verify executed test count from ${runner} output`,
    );
  }
  if (executed <= 0) {
    throw new Error(
      `zero-work guard failed for tests (${label}): ${runner} reported 0 executed tests`,
    );
  }
  return executed;
}

export function resolveDiffBase(root, base) {
  const candidates = base == null ? ['origin/main', 'main'] : [base];
  for (const ref of candidates) {
    const sha = capture(
      root,
      'git',
      ['rev-parse', '--verify', '--end-of-options', ref + '^{commit}'],
      true,
    )?.trim();
    if (!sha) continue;
    const merge = capture(root, 'git', ['merge-base', sha, 'HEAD'], true)?.trim();
    if (!merge) throw new Error('could not determine merge-base between ' + ref + ' and HEAD');
    return merge;
  }
  throw new Error(
    base != null
      ? 'base ref ' + base + ' does not resolve to a commit'
      : 'could not resolve default base ref (origin/main or main); pass --base <ref>',
  );
}

export function gitChangedFiles(root, base) {
  const sha = resolveDiffBase(root, base);
  const diff = capture(root, 'git', ['diff', '-z', '--name-only', '--no-renames', sha]);
  const untracked = capture(root, 'git', ['ls-files', '-z', '--others', '--exclude-standard']);
  return [...new Set((diff + untracked).split('\0').filter(Boolean))].sort();
}

function runCommandStreaming(root, command, cmdArgs, captureOutput) {
  return new Promise((resolve, reject) => {
    const child = spawn(command, cmdArgs, {
      cwd: root,
      stdio: captureOutput ? ['inherit', 'pipe', 'pipe'] : 'inherit',
    });
    let combined = '';
    if (captureOutput) {
      child.stdout.on('data', (chunk) => {
        process.stdout.write(chunk);
        combined += chunk.toString('utf8');
      });
      child.stderr.on('data', (chunk) => {
        process.stderr.write(chunk);
        combined += chunk.toString('utf8');
      });
    }
    child.on('error', reject);
    child.on('close', (code, signal) => {
      resolve({ status: code ?? (signal ? 1 : 0), output: combined });
    });
  });
}

async function main() {
  const { values: args } = parseArgs({
    options: {
      base: { type: 'string' },
      root: { type: 'string' },
      'skip-static': { type: 'boolean' },
      'dry-run': { type: 'boolean' },
      help: { type: 'boolean' },
    },
  });
  if (args.help) {
    return console.log('verify-changed.mjs [--base REF] [--root DIR] [--skip-static] [--dry-run]');
  }
  const root = args.root ? path.resolve(args.root) : fileURLToPath(new URL('../', import.meta.url));
  const changed = gitChangedFiles(root, args.base);
  const plan = classifyChangedFiles(changed, loadWorkspaceGraph(root), {
    exists: (file) => fs.existsSync(path.join(root, file)),
  });
  plan.changed_count = changed.length;
  if (args['dry-run']) {
    console.log(JSON.stringify(plan, null, 2));
    assertZeroWorkPlan(plan);
    return;
  }
  assertZeroWorkPlan(plan);

  const start = performance.now();
  async function step(label, command, cmdArgs, { captureOutput = false } = {}) {
    const t = performance.now();
    console.log(`==> ${label}: ${command} ${cmdArgs.join(' ')}`);
    const result = await runCommandStreaming(root, command, cmdArgs, captureOutput);
    if (result.status !== 0) process.exit(result.status);
    console.log(`    ok (${((performance.now() - t) / 1000).toFixed(2)}s)`);
    return result.output;
  }
  const hasNextest = (process.env.PATH || '').split(path.delimiter).some((dir) => {
    if (!dir) return false;
    try {
      fs.accessSync(path.join(dir, 'cargo-nextest'), fs.constants.X_OK);
      return true;
    } catch {
      return false;
    }
  });
  const runner = hasNextest ? 'nextest' : 'cargo-test';

  async function verify(label, flags) {
    await step(`clippy (${label})`, 'cargo', [
      'clippy',
      '--locked',
      ...flags,
      '--all-targets',
      '--',
      '-D',
      'warnings',
    ]);
    const output = await step(
      `tests (${label})`,
      'cargo',
      buildTestCommandArgs({ hasNextest, flags }),
      { captureOutput: true },
    );
    const executed = assertNonZeroTestsExecuted({ label, runner, output });
    console.log(`    zero-work guard verified ${executed} executed test(s) via ${runner}`);
  }

  if (!args['skip-static']) await step('fast-check', 'just', ['fast-check']);
  if (plan.full_workspace) await verify('full workspace', ['--workspace']);
  else if (plan.affected_crates.length) {
    await verify(
      plan.affected_crates.length + ' affected crates',
      plan.affected_crates.flatMap((pkg) => ['-p', pkg]),
    );
  } else console.log('==> No root workspace Rust crates changed; skipping workspace cargo checks.');
  for (const [name, enabled] of [
    ['alan-gui', plan.check_gui],
    ['alan-ios', plan.check_ios],
  ]) {
    if (!enabled) continue;
    const manifest = path.join(root, 'apps', name, 'Cargo.toml');
    if (!fs.existsSync(manifest)) {
      throw new Error(`zero-work guard failed: affected app manifest missing at ${manifest}`);
    }
    await verify(name, ['--manifest-path', manifest]);
  }
  console.log(
    `✅ Fast change-aware verify passed in ${((performance.now() - start) / 1000).toFixed(2)}s`,
  );
}

if (process.argv[1] && pathToFileURL(process.argv[1]).href === import.meta.url) {
  try {
    await main();
  } catch (e) {
    console.error('error:', e.message);
    process.exitCode = 2;
  }
}
