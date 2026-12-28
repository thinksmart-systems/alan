#!/usr/bin/env node
// Coordinate repository-owned Cargo output without claiming existing caches.
import fs from 'node:fs';
import path from 'node:path';
import os from 'node:os';
import { createHash } from 'node:crypto';
import { execFileSync, spawnSync } from 'node:child_process';
import { isDeepStrictEqual as equal, parseArgs } from 'node:util';
import { pathToFileURL } from 'node:url';
import {
  Busy,
  check,
  contains,
  identity,
  inUse,
  locked,
  lockFd,
  openPaths,
  resolved,
  safeOpen,
  sameFile,
} from './build_fs.mjs';
import { scratchOutputs } from './service_scratch.mjs';

const cacheTag = 'Signature: 8a477f597d28d172789f06886806bc55';
const output = (exe, args, options = {}) =>
  execFileSync(exe, args, { encoding: 'utf8', maxBuffer: 64 * 1024 ** 2, ...options }).trim();
const git = (owner, ...args) => output('git', ['-C', owner, ...args]);
const common = (owner) => git(owner, 'rev-parse', '--path-format=absolute', '--git-common-dir');
export const registry = (owner) =>
  path.join(git(owner, 'rev-parse', '--absolute-git-dir'), 'alan-build-artifacts');
export const admission = (owner) => path.join(common(owner), 'alan-build-admission.lock');
export const sidecar = (root, suffix) =>
  path.join(path.dirname(root), `.${path.basename(root)}.alan-build.${suffix}`);
const exists = (file) => fs.lstatSync(file, { throwIfNoEntry: false }) !== undefined;
const real = (file) => fs.realpathSync.native(file);
const worktrees = (owner) =>
  git(owner, 'worktree', 'list', '--porcelain', '-z')
    .split('\0')
    .filter((line) => line.startsWith('worktree '))
    .map((line) => resolved(line.slice(9)));

export function ownerRoot(file) {
  const checkout = real(git(real(file), 'rev-parse', '--show-toplevel'));
  check(
    sameFile(fs.statSync(checkout, { bigint: true }), fs.statSync(file, { bigint: true })),
    'build owner must be a checkout root',
  );
  return checkout;
}

export function readReceipt(file) {
  const fd = safeOpen(file, fs.constants.O_RDONLY);
  try {
    return JSON.parse(fs.readFileSync(fd, 'utf8'));
  } finally {
    fs.closeSync(fd);
  }
}

export function writeReceipt(file, receipt) {
  const temporary = file + '.' + process.pid + '.tmp';
  const fd = fs.openSync(temporary, 'wx', 0o600);
  try {
    try {
      fs.writeFileSync(fd, JSON.stringify(receipt) + '\n');
      fs.fsyncSync(fd);
    } finally {
      fs.closeSync(fd);
    }
    fs.renameSync(temporary, file);
  } finally {
    if (exists(temporary)) fs.unlinkSync(temporary);
  }
}

export function outputRoots(workspace, target) {
  const env = { ...process.env };
  if (target) env.CARGO_TARGET_DIR = target;
  const meta = JSON.parse(
    output(
      'cargo',
      [
        'metadata',
        '--manifest-path',
        path.join(workspace, 'Cargo.toml'),
        '--no-deps',
        '--locked',
        '--offline',
        '--format-version',
        '1',
      ],
      { cwd: workspace, env },
    ),
  );
  const roots = new Set([meta.target_directory, meta.build_directory ?? meta.target_directory]);
  for (const root of roots)
    check(path.isAbsolute(root) && path.normalize(root) === root, `invalid Cargo output: ${root}`);
  return [...roots].sort();
}

export function validateLocation(owner, root) {
  check(
    path.isAbsolute(root) &&
      !fs.lstatSync(root, { throwIfNoEntry: false })?.isSymbolicLink() &&
      resolved(root) === root,
    `output must not traverse symlinks: ${root}`,
  );
  const home = os.homedir();
  const data = process.env.XDG_DATA_HOME;
  const stores = [
    common(owner),
    path.join(home, 'Library/Application Support/Alan'),
    path.join(home, '.local/share/Alan'),
    path.join(home, '.alan'),
    path.join(home, '.alan-dev'),
  ];
  if (data && path.isAbsolute(data)) stores.push(path.join(data, 'Alan'));
  const protectedRoots = stores.map(resolved);
  check(
    !worktrees(owner).some((p) => contains(root, p)),
    `output contains source or Git state: ${root}`,
  );
  check(
    !protectedRoots.some((p) => contains(p, root) || contains(root, p)),
    `output is inside Git or product state: ${root}`,
  );
}

function registerOutput(owner, root, purpose) {
  validateLocation(owner, root);
  const file = sidecar(root, 'json');
  const expected = { version: 1, owner, path: root, purpose };
  if (exists(file)) {
    const record = readReceipt(file);
    check(
      Object.keys(expected).every((key) => record[key] === expected[key]),
      `build output has another owner or purpose: ${root}`,
    );
    check(!exists(root) || equal(identity(root), record.identity), `build output was replaced: ${root}`);
  } else if (exists(root) && fs.readdirSync(root).length) {
    if (contains(path.join(owner, 'target'), root) && purpose !== 'task') {
      console.error(`Unmanaged existing output; cleanup will skip: ${root}`);
      return;
    }
    throw new Error(`refusing to claim nonempty unowned output: ${root}`);
  }
  fs.mkdirSync(root, { recursive: true });
  if (!fs.readdirSync(root).length)
    fs.writeFileSync(path.join(root, 'CACHEDIR.TAG'), cacheTag + '\n', { flag: 'wx' });
  const record = { ...expected, identity: identity(root) };
  writeReceipt(file, record);
  const records = registry(owner);
  fs.mkdirSync(records, { mode: 0o700, recursive: true });
  writeReceipt(path.join(records, createHash('sha256').update(root).digest('hex') + '.json'), record);
}

export function registeredOutputs(owner) {
  const dir = registry(owner);
  const records = new Map();
  if (!exists(dir)) return records;
  for (const name of fs
    .readdirSync(dir)
    .filter((name) => name.endsWith('.json'))
    .sort()) {
    const file = path.join(dir, name);
    const record = readReceipt(file);
    check(record.version === 1 && record.owner === owner, `invalid checkout output receipt: ${file}`);
    validateLocation(owner, record.path);
    records.set(record.path, { file, record });
  }
  return records;
}

function verifyReceipt(owner, root, record) {
  validateLocation(owner, root);
  check(equal(readReceipt(sidecar(root, 'json')), record), `ownership receipt changed: ${root}`);
  check(equal(identity(root), record.identity), `output was replaced: ${root}`);
}

function inherited(owner) {
  const value = JSON.parse(process.env.ALAN_BUILD_LEASE || '{}');
  if (!Object.keys(value).length) return new Map();
  check(value.owner === owner, 'inherited build lease belongs to another checkout');
  const leases = new Map(Object.entries(value.locks));
  for (const [root, fd] of leases) {
    const opened = fs.fstatSync(fd, { bigint: true });
    const current = fs.lstatSync(sidecar(root, 'lock'), { bigint: true });
    check(opened.isFile() && sameFile(opened, current), `inherited build lock was replaced: ${root}`);
    lockFd(fd, 'shared');
  }
  return leases;
}

// Callback owns the build only until it returns. Pass its descriptors to
// children explicitly so abrupt wrapper exit never revokes a live lease.
export function buildLease(owner, roots, purpose, run) {
  const leases = inherited(owner);
  const owned = [];
  function acquire(root, options) {
    const fd = locked(sidecar(root, 'lock'), options);
    owned.push(fd);
    leases.set(root, fd);
  }
  function leaseAncestors(root) {
    const ancestors = [];
    for (let p = path.dirname(root); ; p = path.dirname(p)) {
      ancestors.push(p);
      if (p === path.dirname(p)) break;
    }
    for (const parent of ancestors.reverse()) {
      if (!leases.has(parent) && exists(sidecar(parent, 'lock')))
        acquire(parent, { mode: 'shared', create: false });
    }
  }
  try {
    // Serialize topology changes, not compilation, across linked worktrees.
    const gate = locked(admission(owner), { timeoutMs: 30000 });
    try {
      for (const root of [...new Set(roots)].sort()) {
        validateLocation(owner, root);
        leaseAncestors(root);
        if (leases.has(root)) continue;
        fs.mkdirSync(path.dirname(root), { recursive: true });
        try {
          acquire(root);
        } catch (error) {
          if (!(error instanceof Busy)) throw error;
          acquire(root, { mode: 'shared', create: false });
          const entry = registeredOutputs(owner).get(root);
          check(
            entry?.record.purpose === purpose,
            `busy output has no matching ownership receipt: ${root}`,
          );
          verifyReceipt(owner, root, entry.record);
          continue;
        }
        registerOutput(owner, root, purpose);
      }
      const records = registeredOutputs(owner);
      for (const root of roots) {
        leaseAncestors(root);
        if (records.has(root)) verifyReceipt(owner, root, records.get(root).record);
        else {
          check(
            contains(path.join(owner, 'target'), root) && !exists(sidecar(root, 'json')),
            `inherited output has no ownership receipt: ${root}`,
          );
          identity(root);
        }
      }
      for (const fd of owned) lockFd(fd, 'shared');
    } finally {
      fs.closeSync(gate);
    }
    return run(leases);
  } finally {
    for (const fd of owned) fs.closeSync(fd);
  }
}

export function inventory(owner, consumers, sizeCache = new Map()) {
  const records = registeredOutputs(owner);
  const roots = new Set([
    ...records.keys(),
    ...outputRoots(owner),
    path.join(owner, 'target/quality-gate'),
  ]);
  return [...roots].sort().map((root) => {
    const row = { path: root, owner, state: 'unknown' };
    try {
      validateLocation(owner, root);
      if (!exists(root)) return { ...row, state: 'absent' };
      identity(root);
      row.activity = consumers == null ? 'unknown' : inUse(root, consumers) ? 'active' : 'idle-at-scan';
      if (!sizeCache.has(root)) sizeCache.set(root, Number(output('du', ['-sk', root]).split(/\s+/)[0]));
      row.allocated_kib = sizeCache.get(root);
      if (records.has(root)) {
        const fd = locked(sidecar(root, 'lock'), { create: false });
        try {
          const { record } = records.get(root);
          verifyReceipt(owner, root, record);
          row.state = 'managed';
          row.purpose = record.purpose;
        } finally {
          fs.closeSync(fd);
        }
      }
    } catch (e) {
      if (e instanceof Busy) row.state = 'active';
      else Object.assign(row, { state: 'unsafe', reason: e.message });
    }
    return row;
  });
}

function inspectTree(dir, depth = 0, cargoLocks = []) {
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const file = path.join(dir, entry.name);
    check(!/^\..*\.alan-build\.json$/.test(entry.name), `contains separately owned output: ${file}`);
    if (entry.isDirectory()) inspectTree(file, depth + 1, cargoLocks);
    if (depth <= 2 && entry.name === '.cargo-lock') cargoLocks.push(file);
    if (depth <= 1 && entry.isSymbolicLink() && fs.existsSync(path.join(file, '.cargo-lock'))) {
      throw new Error(`native Cargo lock traverses a symlink: ${file}`);
    }
  }
  return cargoLocks;
}

export function cleanOutput(owner, root, { file, record }, apply = false, consumers = openPaths) {
  const fds = [];
  try {
    fds.push(locked(admission(owner)));
    fds.push(locked(sidecar(root, 'lock'), { create: false }));
    if (!exists(root)) return 'absent';
    verifyReceipt(owner, root, record);
    check(equal(readReceipt(file), record), `checkout receipt changed: ${root}`);
    for (const entry of registeredOutputs(owner).keys()) {
      check(entry === root || !contains(root, entry), `contains separately owned output: ${root}`);
    }
    const cargoLocks = inspectTree(root);
    const known = new Set([
      'debug',
      'release',
      'doc',
      'package',
      'tmp',
      '.rustc_info.json',
      'CACHEDIR.TAG',
      ...output('rustc', ['--print', 'target-list']).split('\n'),
    ]);
    const unknown = fs.readdirSync(root).filter((name) => !known.has(name));
    check(!unknown.length, `unclassified output entries in ${root}: ${unknown.join(', ')}`);
    const tag = safeOpen(path.join(root, 'CACHEDIR.TAG'), fs.constants.O_RDONLY);
    try {
      const prefix = Buffer.alloc(cacheTag.length);
      fs.readSync(tag, prefix);
      check(prefix.toString() === cacheTag, `invalid Cargo cache tag: ${root}`);
    } finally {
      fs.closeSync(tag);
    }
    for (const file of cargoLocks.sort()) {
      check(resolved(file) === file, `native Cargo lock traverses a symlink: ${file}`);
      fds.push(locked(file, { create: false }));
    }
    check(!inUse(root, consumers()), `active process or consumer: ${root}`);
    if (!apply) return 'would-clean';
    verifyReceipt(owner, root, record);
    // Scope both output settings so ambient build-dir cannot widen deletion.
    execFileSync(
      'cargo',
      [
        'clean',
        '--manifest-path',
        path.join(owner, 'Cargo.toml'),
        '--target-dir',
        root,
        '--config',
        'build.build-dir=' + JSON.stringify(root),
      ],
      { cwd: owner, stdio: ['inherit', 2, 2, fds[0], fds[1]] },
    );
    if (exists(root)) return 'retained-or-recreated';
    fs.unlinkSync(file);
    return 'cleaned';
  } finally {
    for (const fd of fds) fs.closeSync(fd);
  }
}

function cleanup(owner, root, apply, consumers, observed) {
  try {
    const entry = observed ?? registeredOutputs(owner).get(root);
    check(entry, `unregistered output: ${root}`);
    return { path: root, state: cleanOutput(owner, root, entry, apply, consumers) };
  } catch (error) {
    return { path: root, state: 'skipped', reason: error.message };
  }
}

export function runCommand({ owner, workspace, roots, purpose, command, target, evidence, consumers }) {
  let report, log, result;
  if (purpose === 'task') {
    check(target && evidence, 'task output requires --target-dir and --evidence-dir');
    validateLocation(owner, evidence);
    check(
      !roots.some((root) => contains(root, evidence)),
      'task evidence must be outside compiler output',
    );
    fs.mkdirSync(evidence, { recursive: true });
    identity(evidence);
    check(
      !exists(path.join(evidence, 'build.json')),
      'task evidence already exists; select a new evidence directory',
    );
    report = {
      source_sha: git(workspace, 'rev-parse', 'HEAD'),
      source_dirty: Boolean(git(workspace, 'status', '--porcelain')),
      command,
      workspace,
      outputs: roots,
      state: 'running',
    };
  }
  const save = () => writeReceipt(path.join(evidence, 'build.json'), report);
  try {
    if (report) {
      log = fs.openSync(path.join(evidence, 'build.log'), 'wx');
      save();
      console.log('Disposable build diagnostics:', evidence);
    }
    result = buildLease(owner, roots, purpose, (leases) => {
      const env = { ...process.env, ALAN_BUILD_OWNER: owner };
      const stdio = ['inherit', log ?? 'inherit', log ?? 'inherit'];
      const locks = {};
      for (const [root, fd] of leases) {
        locks[root] = stdio.length;
        stdio.push(fd);
      }
      env.ALAN_BUILD_LEASE = JSON.stringify({ owner, locks });
      if (target) env.CARGO_TARGET_DIR = target;
      if (purpose === 'task') {
        env.CARGO_INCREMENTAL = '0';
        env.CARGO_BUILD_BUILD_DIR = target;
      }
      const child = spawnSync(command[0], command.slice(1), { cwd: workspace, env, stdio });
      if (child.error) throw child.error;
      if (child.signal) throw new Error('build interrupted: ' + child.signal);
      return child.status;
    });
  } catch (e) {
    if (log !== undefined) {
      report.state = 'interrupted';
      save();
    }
    throw e;
  } finally {
    if (log !== undefined) fs.closeSync(log);
  }
  if (report) {
    Object.assign(report, { state: 'finished', exit_code: result, cleanup: [] });
    save();
    report.cleanup = roots.map((root) => {
      const row = cleanup(owner, root, true, consumers);
      if (row.state === 'skipped') row.state = 'retained';
      return row;
    });
    save();
  }
  return result;
}

export function main(argv = process.argv.slice(2)) {
  const divider = argv.indexOf('--');
  const command = divider < 0 ? [] : argv.slice(divider + 1);
  const { values: args, positionals } = parseArgs({
    args: divider < 0 ? argv : argv.slice(0, divider),
    allowPositionals: true,
    options: Object.fromEntries(
      [
        'owner',
        'workspace',
        'target-dir',
        'purpose',
        'evidence-dir',
        'apply',
        'all-worktrees',
        'help',
      ].map((name) => [
        name,
        { type: ['apply', 'all-worktrees', 'help'].includes(name) ? 'boolean' : 'string' },
      ]),
    ),
  });
  if (args.help) {
    console.log(
      'build_artifacts.mjs [--owner DIR] run [--workspace DIR] [--target-dir DIR] [--purpose checkout|quality|task] [--evidence-dir DIR] -- COMMAND ...\n' +
        'build_artifacts.mjs [--owner DIR] status|clean [--all-worktrees] [--apply (clean only)]',
    );
    return 0;
  }
  const [action] = positionals;
  check(
    positionals.length === 1 && ['run', 'clean', 'status'].includes(action),
    'expected run, status or clean',
  );
  const owner = ownerRoot(args.owner ?? process.cwd());
  if (action === 'run') {
    check(!args.apply && !args['all-worktrees'] && command.length, 'run requires a command after --');
    const workspace = real(args.workspace ?? owner);
    const purpose = args.purpose ?? 'checkout';
    check(['checkout', 'quality', 'task'].includes(purpose), 'invalid build purpose');
    for (const key of ['target-dir', 'evidence-dir']) {
      if (args[key] !== undefined)
        check(args[key] && !args[key].split('/').includes('..'), 'ambiguous --' + key);
    }
    const target = args['target-dir'] && path.resolve(workspace, args['target-dir']);
    const evidence = args['evidence-dir'] && path.resolve(args['evidence-dir']);
    if (purpose === 'task') {
      check(target && evidence, 'task output requires --target-dir and --evidence-dir');
      process.env.CARGO_BUILD_BUILD_DIR = target;
    }
    return runCommand({
      owner,
      workspace,
      roots: outputRoots(workspace, target),
      purpose,
      command,
      target,
      evidence,
    });
  }
  const allowed = new Set(['owner', 'all-worktrees', ...(action === 'clean' ? ['apply'] : [])]);
  check(
    divider < 0 && Object.keys(args).every((arg) => allowed.has(arg)),
    'unexpected argument to ' + action,
  );
  const owners = args['all-worktrees'] ? [...new Set(worktrees(owner).filter(exists))].sort() : [owner];
  let data;
  if (action === 'status') {
    let consumers, error;
    try {
      consumers = openPaths();
    } catch (e) {
      error = e;
    }
    const sizes = new Map();
    data = {
      build_outputs: owners.flatMap((o) => inventory(o, consumers, sizes)),
      service_scratch: scratchOutputs(false, () => {
        if (error) throw error;
        return consumers;
      }),
    };
  } else {
    const apply = args.apply ?? false;
    const outputs = owners.flatMap((o) =>
      [...registeredOutputs(o)].map(([root, entry]) => cleanup(o, root, apply, openPaths, entry)),
    );
    data = {
      apply,
      outputs,
      service_scratch: scratchOutputs(apply),
      unregistered_outputs: 'not eligible; see status',
    };
  }
  console.log(JSON.stringify(data, null, 2));
  return 0;
}

if (process.argv[1] && pathToFileURL(process.argv[1]).href === import.meta.url) {
  try {
    process.exitCode = main();
  } catch (e) {
    console.error('error:', e.message);
    process.exitCode = 1;
  }
}
