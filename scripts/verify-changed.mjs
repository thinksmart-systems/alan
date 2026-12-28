#!/usr/bin/env node
// Select changed crates and their transitive reverse dependencies. Global
// configuration changes escalate to both standalone apps and the workspace.
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { parseArgs } from 'node:util';
import { spawnSync } from 'node:child_process';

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
  for (const pkg of packages) {
    const dir = path.relative(root, path.dirname(fs.realpathSync.native(pkg.manifest_path)));
    if (dir.startsWith('../')) throw new Error('workspace member outside repository: ' + dir);
    dirs.set(pkg.name, dir);
    for (const dep of pkg.dependencies) {
      if (dep.name !== pkg.name) reverse.get(dep.name)?.add(pkg.name);
    }
  }
  return { dirs, reverse };
}

export function classifyChangedFiles(files, { dirs, reverse }) {
  let full = false,
    gui = false,
    ios = false;
  const direct = new Set();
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
    }
  }
  // Set iteration includes newly appended entries and visits each exactly once.
  const affected = new Set(direct);
  for (const name of affected) {
    for (const dep of reverse.get(name) ?? []) affected.add(dep);
  }
  if (['alan-ap', 'alan-shell', 'alan-agent-protocol'].some((name) => affected.has(name)))
    gui = ios = true;
  return {
    full_workspace: full,
    direct_crates: [...direct].sort(),
    affected_crates: [...affected].sort(),
    check_gui: gui,
    check_ios: ios,
  };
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

function main() {
  const { values: args } = parseArgs({
    options: {
      base: { type: 'string' },
      'skip-static': { type: 'boolean' },
      'dry-run': { type: 'boolean' },
      help: { type: 'boolean' },
    },
  });
  if (args.help) return console.log('verify-changed.mjs [--base REF] [--skip-static] [--dry-run]');
  const root = fileURLToPath(new URL('../', import.meta.url));
  const changed = gitChangedFiles(root, args.base);
  const plan = classifyChangedFiles(changed, loadWorkspaceGraph(root));
  plan.changed_count = changed.length;
  if (args['dry-run']) return console.log(JSON.stringify(plan, null, 2));

  const start = performance.now();
  function step(label, command, ...cmdArgs) {
    const t = performance.now();
    console.log(`==> ${label}: ${command} ${cmdArgs.join(' ')}`);
    const result = spawnSync(command, cmdArgs, { cwd: root, stdio: 'inherit' });
    if (result.error) throw result.error;
    if (result.status !== 0) process.exit(result.status ?? 1);
    console.log(`    ok (${((performance.now() - t) / 1000).toFixed(2)}s)`);
  }
  const hasNextest = (process.env.PATH || '').split(path.delimiter).some((dir) => {
    try {
      fs.accessSync(path.join(dir, 'cargo-nextest'), fs.constants.X_OK);
      return true;
    } catch {
      return false;
    }
  });
  function verify(label, flags) {
    step(
      `clippy (${label})`,
      'cargo',
      'clippy',
      '--locked',
      ...flags,
      '--all-targets',
      '--',
      '-D',
      'warnings',
    );
    step(
      `tests (${label})`,
      'cargo',
      ...(hasNextest ? ['nextest', 'run'] : ['test']),
      '--locked',
      ...flags,
    );
  }
  if (!args['skip-static']) step('fast-check', 'just', 'fast-check');
  if (plan.full_workspace) verify('full workspace', ['--workspace']);
  else if (plan.affected_crates.length) {
    verify(
      plan.affected_crates.length + ' affected crates',
      plan.affected_crates.flatMap((pkg) => ['-p', pkg]),
    );
  } else console.log('==> No root workspace Rust crates changed; skipping workspace cargo checks.');
  for (const [name, enabled] of [
    ['alan-gui', plan.check_gui],
    ['alan-ios', plan.check_ios],
  ]) {
    const manifest = path.join(root, 'apps', name, 'Cargo.toml');
    if (enabled && fs.existsSync(manifest)) verify(name, ['--manifest-path', manifest]);
  }
  console.log(
    `✅ Fast change-aware verify passed in ${((performance.now() - start) / 1000).toFixed(2)}s`,
  );
}

if (process.argv[1] && pathToFileURL(process.argv[1]).href === import.meta.url) {
  try {
    main();
  } catch (e) {
    console.error('error:', e.message);
    process.exitCode = 2;
  }
}
