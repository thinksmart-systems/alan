#!/usr/bin/env node
// Fail-closed local worktree-private stamp for scripts/check-quality.sh.
import { execFileSync } from 'node:child_process';
import { createHash, randomBytes } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

export const STAMP_VERSION = 1;
export const STAMP_FILENAME = 'alan-quality-gate.stamp.json';
export const DEFAULT_MAX_AGE_SECONDS = 1800;
export const GATE_SCRIPT_PATHS = Object.freeze([
  '.githooks/pre-push',
  'scripts/check-quality.sh',
  'scripts/check-rust-quality.sh',
  'scripts/static-checks.mjs',
  'scripts/quality-stamp.mjs',
]);

function sanitizedEnv(env = process.env) {
  return Object.fromEntries(
    Object.entries(env).filter(([key]) => !key.startsWith('GIT_')),
  );
}

function git(repoRoot, args, env = process.env) {
  return execFileSync('git', ['-C', repoRoot, ...args], {
    env: sanitizedEnv(env),
    encoding: 'utf8',
    stdio: ['ignore', 'pipe', 'pipe'],
  }).trim();
}

export function resolveStampPath(repoRoot, env = process.env) {
  const gitDir = git(repoRoot, ['rev-parse', '--absolute-git-dir'], env);
  return path.join(gitDir, STAMP_FILENAME);
}

export function isWorkingTreeClean(repoRoot, env = process.env) {
  const status = git(repoRoot, ['status', '--porcelain', '--untracked-files=all'], env);
  return status.length === 0;
}

export function computeGateScriptsSha256(repoRoot) {
  const hash = createHash('sha256');
  for (const relPath of GATE_SCRIPT_PATHS) {
    const absPath = path.join(repoRoot, relPath);
    const stat = fs.lstatSync(absPath);
    if (!stat.isFile()) {
      throw new Error(`gate script is not a regular file: ${relPath}`);
    }
    const content = fs.readFileSync(absPath);
    hash.update(relPath);
    hash.update('\0');
    hash.update(String(content.length));
    hash.update('\0');
    hash.update(content);
    hash.update('\0');
  }
  return hash.digest('hex');
}

export function readRustcVersion(repoRoot, env = process.env) {
  const output = execFileSync('rustc', ['-vV'], {
    cwd: repoRoot,
    env: sanitizedEnv(env),
    encoding: 'utf8',
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  const normalized = output.replace(/\r\n/g, '\n').trim();
  if (!normalized.startsWith('rustc ')) {
    throw new Error(`unexpected rustc -vV output: ${normalized.slice(0, 80)}`);
  }
  return normalized;
}

export function computeCurrentSnapshot(repoRoot, { env = process.env, baseRef } = {}) {
  const headSha = git(repoRoot, ['rev-parse', 'HEAD'], env);
  const treeSha = git(repoRoot, ['rev-parse', 'HEAD^{tree}'], env);
  if (!/^[0-9a-f]{40}$/.test(headSha) || !/^[0-9a-f]{40}$/.test(treeSha)) {
    throw new Error('could not resolve canonical 40-hex HEAD/tree SHA');
  }
  const effectiveBaseRef = baseRef ?? env.ALAN_QUALITY_BASE_REF ?? '';
  return {
    head_sha: headSha,
    tree_sha: treeSha,
    rustc_version: readRustcVersion(repoRoot, env),
    gate_scripts_sha256: computeGateScriptsSha256(repoRoot),
    base_ref: String(effectiveBaseRef),
  };
}

export function clearQualityStamp(repoRoot, env = process.env) {
  try {
    const stampPath = resolveStampPath(repoRoot, env);
    fs.rmSync(stampPath, { force: true });
    return true;
  } catch {
    return false;
  }
}

function writeJsonAtomic(filePath, payload) {
  const tempPath = `${filePath}.${process.pid}.${Date.now()}.${randomBytes(6).toString('hex')}.tmp`;
  const fd = fs.openSync(tempPath, 'wx', 0o600);
  try {
    try {
      fs.writeFileSync(fd, JSON.stringify(payload, null, 2) + '\n', 'utf8');
      fs.fsyncSync(fd);
    } finally {
      fs.closeSync(fd);
    }
    fs.renameSync(tempPath, filePath);
  } finally {
    fs.rmSync(tempPath, { force: true });
  }
}

function hasPartialSkipEnv(env = process.env) {
  return (
    env.ALAN_STATIC_CHECKS_SKIP_RELEASE_TOOLS === '1' ||
    env.ALAN_RUST_QUALITY_SKIP_FMT === '1' ||
    env.ALAN_RUST_QUALITY_SKIP_DOC === '1'
  );
}

function snapshotsMatch(a, b) {
  return (
    Boolean(a && b) &&
    a.head_sha === b.head_sha &&
    a.tree_sha === b.tree_sha &&
    a.rustc_version === b.rustc_version &&
    a.gate_scripts_sha256 === b.gate_scripts_sha256 &&
    (a.base_ref ?? '') === (b.base_ref ?? '')
  );
}

export function captureStartSnapshot(repoRoot, outPath, { env = process.env, baseRef } = {}) {
  fs.rmSync(outPath, { force: true });
  if (hasPartialSkipEnv(env)) {
    return { captured: false, reason: 'partial quality gate skips are active' };
  }
  if (!isWorkingTreeClean(repoRoot, env)) {
    return { captured: false, reason: 'working tree is dirty at gate startup' };
  }
  const snapshot = computeCurrentSnapshot(repoRoot, { env, baseRef });
  fs.mkdirSync(path.dirname(outPath), { recursive: true });
  writeJsonAtomic(outPath, { version: STAMP_VERSION, ...snapshot });
  return { captured: true, snapshot_path: outPath, snapshot };
}

export function writeQualityStamp(
  repoRoot,
  {
    env = process.env,
    nowEpoch = Math.floor(Date.now() / 1000),
    baseRef,
    expectedSnapshot,
    expectedSnapshotPath,
  } = {},
) {
  const stampPath = resolveStampPath(repoRoot, env);
  if (hasPartialSkipEnv(env)) {
    fs.rmSync(stampPath, { force: true });
    return { written: false, reason: 'partial quality gate skips are active', stamp_path: stampPath };
  }
  if (!isWorkingTreeClean(repoRoot, env)) {
    fs.rmSync(stampPath, { force: true });
    return { written: false, reason: 'working tree is dirty', stamp_path: stampPath };
  }
  let startSnapshot = expectedSnapshot ?? null;
  if (expectedSnapshotPath !== undefined) {
    let stat;
    try {
      stat = fs.lstatSync(expectedSnapshotPath);
    } catch {
      fs.rmSync(stampPath, { force: true });
      return {
        written: false,
        reason: 'missing clean startup snapshot (tree was dirty or uncaptured at gate start)',
        stamp_path: stampPath,
      };
    }
    if (stat.isSymbolicLink() || !stat.isFile()) {
      fs.rmSync(stampPath, { force: true });
      return { written: false, reason: 'invalid startup snapshot file', stamp_path: stampPath };
    }
    try {
      startSnapshot = JSON.parse(fs.readFileSync(expectedSnapshotPath, 'utf8'));
    } catch {
      fs.rmSync(stampPath, { force: true });
      return { written: false, reason: 'unreadable startup snapshot JSON', stamp_path: stampPath };
    }
  }
  const snapshot = computeCurrentSnapshot(repoRoot, { env, baseRef });
  if (startSnapshot !== null && !snapshotsMatch(startSnapshot, snapshot)) {
    fs.rmSync(stampPath, { force: true });
    return {
      written: false,
      reason: 'repository state changed while quality gate was running',
      stamp_path: stampPath,
    };
  }
  const stamp = {
    version: STAMP_VERSION,
    ...snapshot,
    timestamp_epoch: Math.floor(nowEpoch),
  };
  fs.mkdirSync(path.dirname(stampPath), { recursive: true });
  writeJsonAtomic(stampPath, stamp);
  return { written: true, stamp_path: stampPath, stamp };
}

export function verifyQualityStamp(
  repoRoot,
  {
    expectedHeadSha,
    maxAgeSeconds = DEFAULT_MAX_AGE_SECONDS,
    nowEpoch = Math.floor(Date.now() / 1000),
    env = process.env,
    baseRef,
  } = {},
) {
  if (env.ALAN_PRE_PUSH_FORCE === '1') {
    return { ok: false, reason: 'forced by ALAN_PRE_PUSH_FORCE=1' };
  }
  let stampPath;
  try {
    stampPath = resolveStampPath(repoRoot, env);
  } catch (err) {
    return { ok: false, reason: `git dir unavailable: ${err.message}` };
  }
  let stat;
  try {
    stat = fs.lstatSync(stampPath);
  } catch {
    return { ok: false, reason: 'quality stamp not found' };
  }
  if (stat.isSymbolicLink() || !stat.isFile()) {
    return { ok: false, reason: 'quality stamp must be a regular non-symlink file' };
  }
  let stamp;
  try {
    stamp = JSON.parse(fs.readFileSync(stampPath, 'utf8'));
  } catch {
    return { ok: false, reason: 'quality stamp is unreadable or invalid JSON' };
  }
  if (!stamp || typeof stamp !== 'object' || stamp.version !== STAMP_VERSION) {
    return { ok: false, reason: 'unsupported quality stamp version' };
  }
  if (!isWorkingTreeClean(repoRoot, env)) {
    return { ok: false, reason: 'working tree is not clean' };
  }
  let current;
  try {
    current = computeCurrentSnapshot(repoRoot, { env, baseRef });
  } catch (err) {
    return { ok: false, reason: `failed to snapshot repository state: ${err.message}` };
  }
  if (expectedHeadSha && expectedHeadSha !== current.head_sha) {
    return { ok: false, reason: 'pushed commit does not match HEAD' };
  }
  if (stamp.head_sha !== current.head_sha) {
    return { ok: false, reason: 'stamp head_sha does not match HEAD' };
  }
  if (stamp.tree_sha !== current.tree_sha) {
    return { ok: false, reason: 'stamp tree_sha does not match HEAD tree' };
  }
  if (stamp.rustc_version !== current.rustc_version) {
    return { ok: false, reason: 'rustc toolchain version changed since stamp' };
  }
  if (stamp.gate_scripts_sha256 !== current.gate_scripts_sha256) {
    return { ok: false, reason: 'quality gate scripts changed since stamp' };
  }
  if ((stamp.base_ref ?? '') !== current.base_ref) {
    return { ok: false, reason: 'ALAN_QUALITY_BASE_REF changed since stamp' };
  }
  if (
    typeof stamp.timestamp_epoch !== 'number' ||
    !Number.isInteger(stamp.timestamp_epoch) ||
    !Number.isFinite(stamp.timestamp_epoch)
  ) {
    return { ok: false, reason: 'invalid stamp timestamp' };
  }
  const ageSeconds = Math.floor(nowEpoch) - stamp.timestamp_epoch;
  if (ageSeconds < 0) {
    return { ok: false, reason: 'quality stamp timestamp is in the future' };
  }
  if (ageSeconds > maxAgeSeconds) {
    return { ok: false, reason: `quality stamp expired (${ageSeconds}s > ${maxAgeSeconds}s)` };
  }
  return {
    ok: true,
    short_sha: current.head_sha.slice(0, 9),
    age_seconds: ageSeconds,
    stamp_path: stampPath,
    stamp,
  };
}

function parseCliArgs(argv) {
  const [command, ...rest] = argv;
  const opts = { repo: process.cwd() };
  for (let i = 0; i < rest.length; i++) {
    const arg = rest[i];
    if (arg === '--repo' && rest[i + 1]) opts.repo = rest[++i];
    else if (arg === '--expected-head' && rest[i + 1]) opts.expectedHeadSha = rest[++i];
    else if (arg === '--max-age' && rest[i + 1]) opts.maxAgeSeconds = Number(rest[++i]);
    else if (arg === '--out' && rest[i + 1]) opts.outPath = rest[++i];
    else if (arg === '--expected-snapshot' && rest[i + 1]) opts.expectedSnapshotPath = rest[++i];
    else throw new Error(`unexpected argument: ${arg}`);
  }
  return { command, opts };
}

function runCli(argv = process.argv.slice(2)) {
  const { command, opts } = parseCliArgs(argv);
  if (command === 'capture') {
    if (!opts.outPath) throw new Error('capture requires --out <path>');
    const result = captureStartSnapshot(opts.repo, opts.outPath);
    if (!result.captured) {
      process.stderr.write(`quality-stamp: startup snapshot skipped (${result.reason})\n`);
    }
    return 0;
  }
  if (command === 'write') {
    const result = writeQualityStamp(opts.repo, {
      expectedSnapshotPath: opts.expectedSnapshotPath,
    });
    if (!result.written) {
      process.stderr.write(`quality-stamp: skipped (${result.reason})\n`);
    }
    return 0;
  }
  if (command === 'clear') {
    clearQualityStamp(opts.repo);
    return 0;
  }
  if (command === 'verify') {
    const result = verifyQualityStamp(opts.repo, {
      expectedHeadSha: opts.expectedHeadSha,
      maxAgeSeconds:
        Number.isFinite(opts.maxAgeSeconds) && opts.maxAgeSeconds > 0
          ? opts.maxAgeSeconds
          : DEFAULT_MAX_AGE_SECONDS,
    });
    if (!result.ok) {
      process.stderr.write(`quality-stamp: ${result.reason}\n`);
      return 1;
    }
    process.stdout.write(`${result.short_sha}\n`);
    return 0;
  }
  process.stderr.write(
    'usage: quality-stamp.mjs <capture|write|clear|verify> [--repo DIR] [--out PATH] [--expected-snapshot PATH] [--expected-head SHA]\n',
  );
  return 2;
}

if (
  process.argv[1] &&
  fs.existsSync(process.argv[1]) &&
  pathToFileURL(fs.realpathSync.native(process.argv[1])).href ===
    pathToFileURL(fs.realpathSync.native(fileURLToPath(import.meta.url))).href
) {
  try {
    process.exitCode = runCli();
  } catch (err) {
    process.stderr.write(`quality-stamp: ${err.message}\n`);
    process.exitCode = 1;
  }
}
