// Unix safety and ownership checks shared by Cargo leases and scratch stores.
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawnSync, execFileSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const { O_RDWR, O_CREAT, O_NOFOLLOW, O_NONBLOCK } = fs.constants;
export const check = (ok, message) => {
  if (!ok) throw new Error(message);
};

// The only native operations Node lacks here are flock and directory-fd based
// recursive removal. Avoid Cargo, whose own build directories we coordinate.
let helper;
const helperTemp = os.tmpdir();
export function native(...args) {
  if (!helper) {
    const dir = fs.mkdtempSync(path.join(helperTemp, 'alan-build-lock-'));
    process.once('exit', () => fs.rmSync(dir, { recursive: true, force: true }));
    const exe = path.join(dir, 'build-lock');
    execFileSync('rustc', ['--edition=2024', 'build_lock.rs', '-o', exe], {
      cwd: fileURLToPath(new URL('.', import.meta.url)),
      stdio: 'inherit',
      env: { ...process.env, RUSTUP_AUTO_INSTALL: '0' },
    });
    helper = exe;
  }
  return spawnSync(helper, ...args);
}

export function resolved(file) {
  // Canonicalize the existing prefix, including an XDG root alias, even
  // before the target directory itself exists.
  try {
    return fs.realpathSync.native(file);
  } catch (e) {
    if (e.code !== 'ENOENT' || path.dirname(file) === file) throw e;
    return path.join(resolved(path.dirname(file)), path.basename(file));
  }
}

export function identity(file) {
  const info = fs.lstatSync(file);
  check(info.isDirectory() && info.uid === process.getuid(), `not an owned directory: ${file}`);
  check(resolved(file) === file, `output path changed or traverses a symlink: ${file}`);
  check(
    Number.isSafeInteger(info.ino) && Number.isSafeInteger(info.dev),
    `directory identity exceeds safe JSON integer range: ${file}`,
  );
  return [info.dev, info.ino];
}

export function sameFile(a, b) {
  return a.dev === b.dev && a.ino === b.ino;
}

export function safeOpen(file, flags) {
  const fd = fs.openSync(file, flags | O_NOFOLLOW | O_NONBLOCK, 0o600);
  try {
    const info = fs.fstatSync(fd);
    check(
      info.isFile() && info.uid === process.getuid() && info.nlink === 1,
      `unsafe build lock or receipt: ${file}`,
    );
    return fd;
  } catch (e) {
    fs.closeSync(fd);
    throw e;
  }
}

export class Busy extends Error {}
export function lockFd(fd, mode, timeoutMs = 0) {
  const deadline = performance.now() + timeoutMs;
  for (;;) {
    const result = native([mode], { stdio: [fd, 'ignore', 'pipe'], encoding: 'utf8' });
    if (result.error) throw result.error;
    if (result.status === 0) return;
    if (result.status !== 75) throw new Error(result.stderr || 'cannot lock output');
    if (performance.now() >= deadline) throw new Busy('build lock is busy');
    Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 10);
  }
}

export function locked(file, { mode = 'exclusive', create = true, timeoutMs } = {}) {
  const fd = safeOpen(file, O_RDWR | (create ? O_CREAT : 0));
  try {
    lockFd(fd, mode, timeoutMs);
    check(
      sameFile(fs.fstatSync(fd, { bigint: true }), fs.lstatSync(file, { bigint: true })),
      `lock changed during acquisition: ${file}`,
    );
    return fd;
  } catch (e) {
    fs.closeSync(fd);
    throw e;
  }
}

export function openPaths() {
  const result = spawnSync(
    'lsof',
    ['-nP', '-a', '-u', String(process.getuid()), '-p', '^' + process.pid, '-F', 'n'],
    { encoding: 'utf8', maxBuffer: 128 * 1024 ** 2 },
  );
  check(
    !result.error && result.status === 0 && !result.stderr.trim(),
    'cannot establish process/open-file state; cleanup skipped',
  );
  const paths = new Set(
    result.stdout
      .split('\n')
      .filter((line) => line.startsWith('n/'))
      .map((line) => line.slice(1)),
  );
  return [...paths].map((file) => resolved(file));
}

export const contains = (root, file) =>
  root === file || file.startsWith(root.endsWith('/') ? root : root + '/');
export const inUse = (root, files) => files.some((file) => contains(root, file));
