// Crash-safe atomic JSON state persistence and exclusive advisory locking
// with TOCTOU-safe stale-PID recovery for the local Merge Queue.
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { createHash, randomBytes } from 'node:crypto';
import { resolveRepoCommonDir } from './git.mjs';

export const QUEUE_SCHEMA_VERSION = 1;

const STALE_CORRUPT_LOCK_AGE_MS = 5000;
const STALE_RECLAIM_LOCK_AGE_MS = 10000;

export class QueueLockError extends Error {
  constructor(message) {
    super(message);
    this.name = 'QueueLockError';
  }
}

export function defaultStateDir(repoRoot) {
  const commonDir = resolveRepoCommonDir(repoRoot);
  const hash = createHash('sha256').update(commonDir).digest('hex').slice(0, 16);
  const xdg = process.env.XDG_STATE_HOME;
  const base = xdg && path.isAbsolute(xdg) ? xdg : path.join(os.homedir(), '.local', 'state');
  return path.join(base, 'alan-merge-queue', hash);
}

export function queueStatePath(stateDir) {
  return path.join(stateDir, 'queue.json');
}

export function writeJsonAtomic(filePath, data) {
  const dir = path.dirname(filePath);
  fs.mkdirSync(dir, { recursive: true, mode: 0o700 });
  const tmpPath = path.join(
    dir,
    `.${path.basename(filePath)}.${process.pid}.${randomBytes(6).toString('hex')}.tmp`,
  );
  const content = JSON.stringify(data, null, 2) + '\n';
  const fd = fs.openSync(tmpPath, 'wx', 0o600);
  let closed = false;
  try {
    fs.writeFileSync(fd, content, 'utf8');
    fs.fsyncSync(fd);
    fs.closeSync(fd);
    closed = true;
    fs.renameSync(tmpPath, filePath);
    try {
      const dirFd = fs.openSync(dir, fs.constants.O_RDONLY);
      try {
        fs.fsyncSync(dirFd);
      } finally {
        fs.closeSync(dirFd);
      }
    } catch {
      // Directory fsync is best-effort across filesystems.
    }
  } finally {
    if (!closed) {
      try {
        fs.closeSync(fd);
      } catch {
        // ignore
      }
    }
    if (fs.existsSync(tmpPath)) {
      try {
        fs.unlinkSync(tmpPath);
      } catch {
        // ignore
      }
    }
  }
}

export function isPidAlive(pid) {
  if (!Number.isInteger(pid) || pid <= 0) return false;
  try {
    process.kill(pid, 0);
    return true;
  } catch (err) {
    if (err && err.code === 'ESRCH') return false;
    if (err && err.code === 'EPERM') return true;
    return true; // fail closed on unknown error
  }
}

function readLockFile(lockPath) {
  try {
    const stat = fs.lstatSync(lockPath);
    if (!stat.isFile()) {
      return { exists: true, stat, parsed: null, raw: '', nonFile: true };
    }
    const raw = fs.readFileSync(lockPath, 'utf8');
    try {
      return { exists: true, stat, parsed: JSON.parse(raw), raw };
    } catch {
      return { exists: true, stat, parsed: null, raw };
    }
  } catch (err) {
    if (err && err.code === 'ENOENT') return { exists: false };
    throw err;
  }
}

function createLockFileExclusive(lockPath, payload) {
  const fd = fs.openSync(lockPath, 'wx', 0o600);
  try {
    fs.writeFileSync(fd, payload, 'utf8');
    fs.fsyncSync(fd);
  } finally {
    fs.closeSync(fd);
  }
}

function safeUnlinkOwnedLock(lockPath, expectedToken) {
  try {
    const info = readLockFile(lockPath);
    if (info.exists && !info.nonFile && info.parsed && info.parsed.token === expectedToken) {
      fs.unlinkSync(lockPath);
    }
  } catch {
    // ignore cleanup errors
  }
}

function isLockStale(info, staleAgeMs = STALE_CORRUPT_LOCK_AGE_MS) {
  if (!info.exists || info.nonFile) return false;
  const ageMs = Date.now() - info.stat.mtimeMs;
  if (!info.parsed || typeof info.parsed !== 'object') {
    return ageMs >= staleAgeMs;
  }
  const { pid, hostname } = info.parsed;
  if (hostname && hostname !== os.hostname()) return false;
  if (!Number.isInteger(pid) || pid <= 0) {
    return ageMs >= staleAgeMs;
  }
  return !isPidAlive(pid);
}

export function inspectQueueLock(stateDir) {
  const lockInfo = readLockFile(path.join(stateDir, 'queue.lock'));
  const locked = lockInfo.exists && !isLockStale(lockInfo, STALE_CORRUPT_LOCK_AGE_MS);
  return { locked, lock: locked ? lockInfo.parsed : null };
}

export function acquireQueueLock(stateDir, command = 'unknown') {
  fs.mkdirSync(stateDir, { recursive: true, mode: 0o700 });
  const lockPath = path.join(stateDir, 'queue.lock');
  const reclaimPath = path.join(stateDir, 'queue.lock.reclaim');
  const token = randomBytes(16).toString('hex');
  const metadata = {
    pid: process.pid,
    hostname: os.hostname(),
    token,
    command,
    acquired_at: new Date().toISOString(),
  };
  const payload = JSON.stringify(metadata, null, 2) + '\n';

  for (let attempt = 0; attempt < 2; attempt++) {
    try {
      createLockFileExclusive(lockPath, payload);
      return {
        lockPath,
        metadata,
        release() {
          safeUnlinkOwnedLock(lockPath, token);
        },
      };
    } catch (err) {
      if (!err || err.code !== 'EEXIST') throw err;
    }

    const existing = readLockFile(lockPath);
    if (!existing.exists) continue;

    if (!isLockStale(existing, STALE_CORRUPT_LOCK_AGE_MS)) {
      const holderPid = existing.parsed?.pid ?? 'unknown';
      const holderCmd = existing.parsed?.command ?? 'unknown';
      throw new QueueLockError(
        `merge queue lock is already held by pid ${holderPid} (${holderCmd}) at ${lockPath}`,
      );
    }

    // Serialize stale-PID recovery through an exclusive reclaim lock to prevent TOCTOU races.
    const reclaimToken = randomBytes(12).toString('hex');
    const reclaimPayload =
      JSON.stringify({
        pid: process.pid,
        hostname: os.hostname(),
        token: reclaimToken,
        acquired_at: new Date().toISOString(),
      }) + '\n';

    let reclaimAcquired = false;
    try {
      createLockFileExclusive(reclaimPath, reclaimPayload);
      reclaimAcquired = true;
    } catch (err) {
      if (err && err.code === 'EEXIST') {
        const reclaimInfo = readLockFile(reclaimPath);
        if (reclaimInfo.exists && isLockStale(reclaimInfo, STALE_RECLAIM_LOCK_AGE_MS)) {
          try {
            fs.unlinkSync(reclaimPath);
          } catch {
            // ignore race
          }
          try {
            createLockFileExclusive(reclaimPath, reclaimPayload);
            reclaimAcquired = true;
          } catch {
            throw new QueueLockError(`merge queue lock contention during stale recovery at ${lockPath}`);
          }
        } else {
          throw new QueueLockError(`merge queue lock contention during stale recovery at ${lockPath}`);
        }
      } else {
        throw err;
      }
    }

    try {
      const current = readLockFile(lockPath);
      if (current.exists) {
        if (!isLockStale(current, STALE_CORRUPT_LOCK_AGE_MS)) {
          const holderPid = current.parsed?.pid ?? 'unknown';
          throw new QueueLockError(
            `merge queue lock is already held by pid ${holderPid} at ${lockPath}`,
          );
        }
        fs.unlinkSync(lockPath);
      }
      createLockFileExclusive(lockPath, payload);
      return {
        lockPath,
        metadata,
        release() {
          safeUnlinkOwnedLock(lockPath, token);
        },
      };
    } catch (err) {
      if (err instanceof QueueLockError) throw err;
      if (err && err.code === 'EEXIST') {
        throw new QueueLockError(`merge queue lock contention at ${lockPath}`);
      }
      throw err;
    } finally {
      if (reclaimAcquired) safeUnlinkOwnedLock(reclaimPath, reclaimToken);
    }
  }

  throw new QueueLockError(`could not acquire merge queue lock at ${lockPath}`);
}

export function withQueueLock(stateDir, command, fn) {
  const lock = acquireQueueLock(stateDir, command);
  try {
    return fn(lock);
  } finally {
    lock.release();
  }
}

export function createEmptyState(repoCommonDir) {
  return {
    schema_version: QUEUE_SCHEMA_VERSION,
    repo_common_dir: repoCommonDir,
    next_seq: 1,
    updated_at: new Date().toISOString(),
    stats: {
      total_gate_runs: 0,
      total_batches_attempted: 0,
      total_landed: 0,
      total_bounced: 0,
    },
    items: [],
  };
}

export function loadQueueState(stateDir, repoCommonDir) {
  const filePath = queueStatePath(stateDir);
  if (!fs.existsSync(filePath)) return createEmptyState(repoCommonDir);
  let parsed;
  try {
    parsed = JSON.parse(fs.readFileSync(filePath, 'utf8'));
  } catch (err) {
    throw new Error(`corrupt merge queue state at ${filePath}: ${err.message}`);
  }
  if (
    !parsed ||
    typeof parsed !== 'object' ||
    parsed.schema_version !== QUEUE_SCHEMA_VERSION ||
    !Array.isArray(parsed.items)
  ) {
    throw new Error(`invalid merge queue state schema at ${filePath}`);
  }
  parsed.stats ??= {
    total_gate_runs: 0,
    total_batches_attempted: 0,
    total_landed: 0,
    total_bounced: 0,
  };
  parsed.next_seq ??= parsed.items.length + 1;
  return parsed;
}

export function saveQueueState(stateDir, state) {
  state.updated_at = new Date().toISOString();
  writeJsonAtomic(queueStatePath(stateDir), state);
}
