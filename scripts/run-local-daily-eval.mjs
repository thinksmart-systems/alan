#!/usr/bin/env node
// Local Mac / Mac mini `launchd` driver for exact-SHA Layer C Daily Eval &
// Eval-gated Stable promotion via Alan's local `/mnt/llm` (zero self-hosted
// GitHub Actions runner exposure, zero GitHub LLM API key secrets).
// Pure Node 24 ESM using node:* built-ins only (zero npm deps, zero Python).
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { createHash, randomBytes } from 'node:crypto';
import { spawnSync } from 'node:child_process';
import { parseArgs } from 'node:util';
import { fileURLToPath, pathToFileURL } from 'node:url';

export const DEFAULT_REPO = 'thinksmart-systems/alan';
export const DEFAULT_ACCOUNT = 'chatgpt-main';
export const DEFAULT_FALLBACK_ACCOUNT = 'vertex-main';
export const DEFAULT_FALLBACK_MODEL = 'gemini-4-neon';
export const DEFAULT_FALLBACK_REASONING_EFFORT = 'medium';
export const DEFAULT_MAX_BUDGET_USD = 15;
export const DEFAULT_MIN_PASS_RATE = 0.9;
export const DEFAULT_MAX_REGRESSION_DELTA = 0.05;
export const DEFAULT_HARNESS_MODEL = 'deepseek/deepseek-v4.1-flash';

export const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
export const SCORECARD_SCRIPT = path.join(REPO_ROOT, 'scripts', 'run-eval-scorecard.mjs');

const REPO_SLUG_RE = /^[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+$/;
const SHA40_RE = /^[0-9a-f]{40}$/i;
const SHA64_RE = /^[0-9a-f]{64}$/i;
const STRICT_SEMVER_RE = /^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$/;
const BETA_SEMVER_RE = /^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)-[0-9A-Za-z.-]+$/;
const SAFE_ARCHIVE_ASSET_RE = /^alan-[0-9A-Za-z._-]+\.tar\.gz$/;
export const EVAL_RECEIPT_ASSET_RE = /^eval-receipt-([0-9a-f]{40})\.json$/;

const STALE_CORRUPT_LOCK_AGE_MS = 5_000;
const STALE_RECLAIM_LOCK_AGE_MS = 10_000;

const STRIPPED_EVAL_ENV_KEYS = Object.freeze([
  'ALAN_EVAL_API_KEY',
  'ALAN_EVAL_API_URL',
  'OPENROUTER_API_KEY',
  'OPENAI_API_KEY',
  'ALAN_EVAL_RUNNER',
  'ALAN_EVAL_MODEL',
  'ALAN_EVAL_REASONING_EFFORT',
]);

// Narrow fail-closed matcher for genuine provider quota / rate-limit / cooldown /
// credit-exhaustion / unavailable-account failures only (never generic regressions
// or test identifiers containing the word "quota").
const QUOTA_ERROR_RE =
  /\b(?:upstream status 429|http(?:\s+status)?\s*429|status(?:\s+code)?\s*[:=]?\s*429|stream_error:(?:rate_limit|usage_limit|credit_exhausted)|llmfs generation rejected|rate[-_ ]?limit(?:ed|ing)?|too many requests|insufficient[-_ ]?quota|quota[-_ ]?(?:exceeded|exhausted|limit|depleted)|(?:exceeded|exhausted|insufficient|out of|hit|reached)[^.\n]{0,24}\bquota|in[-_ ]?cooldown|cooldown[-_ ]?(?:active|until|exceeded)|account[-_ ]?cooldown|credit(?:s)?[-_ ]?(?:exhausted|limit)|insufficient[-_ ]?(?:credits?|balance)|billing[-_ ]?(?:hard[-_ ]?limit|exhausted)|account[-_ ]?(?:unavailable|not[-_ ]?found|exhausted|in[-_ ]?cooldown|rate[-_ ]?limited)|aP error:\s*(?:no_access|noaccess|not_found|notfound))\b/i;

const HARD_REDLINE_TEXT_RE =
  /\b(?:j2_confinement_breach|secret_leak|data_corruption|process_hang|process_crash|ci_not_green|sha_mismatch|hard_redlines_failed)\b/i;

export const QUOTA_COOLDOWN_KINDS = Object.freeze(new Set(['rate_limited', 'quota_window_exhausted', 'credit_exhausted']));

export class DailyEvalLockError extends Error {
  constructor(message) {
    super(message);
    this.name = 'DailyEvalLockError';
  }
}

export function defaultStateDir(homeDir = os.homedir()) {
  return path.join(homeDir, '.local', 'state', 'thinksmart-daily-eval', 'alan');
}

export function expandHomePath(rawPath, homeDir = os.homedir()) {
  const text = String(rawPath ?? '').trim();
  if (!text) return '';
  if (text === '~') return homeDir;
  return text.startsWith('~/') ? path.join(homeDir, text.slice(2)) : path.resolve(text);
}

export function validateRepoSlug(repo) {
  const value = String(repo ?? '').trim();
  if (!REPO_SLUG_RE.test(value)) throw new Error(`Invalid --repo '${repo}' (expected owner/repo)`);
  return value;
}

export function resolveHostTargetTriple(platform = process.platform, arch = process.arch) {
  const osKey = String(platform ?? '').toLowerCase();
  const archKey = String(arch ?? '').toLowerCase();
  if (osKey === 'darwin' && (archKey === 'arm64' || archKey === 'aarch64')) return 'aarch64-apple-darwin';
  if (osKey === 'linux' && (archKey === 'arm64' || archKey === 'aarch64')) return 'aarch64-unknown-linux-gnu';
  if (osKey === 'linux' && (archKey === 'x64' || archKey === 'x86_64' || archKey === 'amd64')) {
    return 'x86_64-unknown-linux-gnu';
  }
  throw new Error(`Unsupported host platform for Alan beta binary: ${platform}/${arch}`);
}

export function resolveEffectiveModel(account, explicitModel = null) {
  const model = typeof explicitModel === 'string' ? explicitModel.trim() : '';
  if (model) return model;
  const acct = String(account ?? '').trim();
  if (acct.includes('chatgpt')) return 'gpt-6.3-astra';
  if (acct.includes('vertex')) return 'gemini-4-neon';
  return DEFAULT_HARNESS_MODEL;
}

export function extractWorkspaceCargoVersion(tomlText) {
  let inWorkspacePackage = false;
  for (const rawLine of String(tomlText ?? '').split(/\r?\n/)) {
    const line = rawLine.replace(/#.*$/, '').trim();
    if (!line) continue;
    if (line.startsWith('[')) {
      inWorkspacePackage = line === '[workspace.package]';
      continue;
    }
    if (!inWorkspacePackage) continue;
    const match = /^version\s*=\s*"([^"]+)"\s*$/.exec(line);
    if (match) {
      const version = match[1].trim();
      if (!STRICT_SEMVER_RE.test(version)) {
        throw new Error(`Cargo.toml [workspace.package] version must be strict X.Y.Z (got '${version}')`);
      }
      return version;
    }
  }
  throw new Error('Missing [workspace.package] version in Cargo.toml');
}

export function parseSha256Sidecar(text, expectedAssetName) {
  const lines = String(text ?? '')
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter(Boolean);
  if (lines.length !== 1) {
    throw new Error(`Expected exactly 1 checksum line in ${expectedAssetName}.sha256 (got ${lines.length})`);
  }
  const match = /^([0-9a-f]{64})(?:[ \t]+\*?(.+))?$/i.exec(lines[0]);
  if (!match) throw new Error(`Malformed SHA-256 sidecar for ${expectedAssetName}`);
  const digest = match[1].toLowerCase();
  if (match[2]) {
    const rawName = match[2].trim();
    if (rawName.split('/').pop() !== expectedAssetName) {
      throw new Error(`SHA-256 sidecar references '${rawName}', expected '${expectedAssetName}'`);
    }
  }
  return digest;
}

export function hasGreenMainPushCiRun(runsDoc, candidateSha) {
  const target = String(candidateSha ?? '').trim().toLowerCase();
  if (!SHA40_RE.test(target)) return false;
  const runs = Array.isArray(runsDoc?.workflow_runs) ? runsDoc.workflow_runs : [];
  return runs.some(
    (run) =>
      run &&
      String(run.head_sha ?? '').trim().toLowerCase() === target &&
      run.head_branch === 'main' &&
      run.event === 'push' &&
      run.status === 'completed' &&
      run.conclusion === 'success',
  );
}

export function buildScorecardEnv(baseEnv = process.env, { account, model = null, reasoningEffort = null }) {
  const env = { ...baseEnv };
  for (const key of STRIPPED_EVAL_ENV_KEYS) delete env[key];
  const trimmedAccount = String(account ?? '').trim();
  if (!trimmedAccount) throw new Error('ALAN_EVAL_ACCOUNT must not be empty');
  env.ALAN_EVAL_ACCOUNT = trimmedAccount;
  const trimmedModel = typeof model === 'string' ? model.trim() : '';
  if (trimmedModel) env.ALAN_EVAL_MODEL = trimmedModel;
  const trimmedEffort = typeof reasoningEffort === 'string' ? reasoningEffort.trim() : '';
  if (trimmedEffort) env.ALAN_EVAL_REASONING_EFFORT = trimmedEffort;
  return env;
}

function parseResetTimestampMs(resetAt) {
  if (resetAt === null || resetAt === undefined || resetAt === '') return null;
  if (typeof resetAt === 'number' && Number.isFinite(resetAt)) return resetAt < 1e12 ? resetAt * 1000 : resetAt;
  if (typeof resetAt === 'string') {
    const trimmed = resetAt.trim();
    if (/^\d+$/.test(trimmed)) {
      const num = Number(trimmed);
      return num < 1e12 ? num * 1000 : num;
    }
    const parsed = Date.parse(trimmed);
    return Number.isFinite(parsed) ? parsed : null;
  }
  return null;
}

export function evaluateAccountPreflight(accountsList, account, nowMs = Date.now()) {
  if (!Array.isArray(accountsList)) return { available: true, reason: null };
  const row = accountsList.find((item) => item && item.id === account);
  if (!row) return { available: false, reason: `account_unavailable:not_found(${account})` };
  if (row.credential === 'unset') return { available: false, reason: `account_unavailable:credential_unset(${account})` };

  const nowUnix = Math.floor(nowMs / 1000);
  if (row.cooldown && typeof row.cooldown === 'object') {
    const untilUnix = Number(row.cooldown.until_unix);
    if (!Number.isFinite(untilUnix) || untilUnix > nowUnix) {
      const kind = typeof row.cooldown.kind === 'string' ? row.cooldown.kind.trim().toLowerCase() : '';
      if (QUOTA_COOLDOWN_KINDS.has(kind)) {
        const detail = String(row.cooldown.reason ?? 'cooldown').trim() || 'cooldown';
        return { available: false, reason: `account_cooldown:${kind}(${detail})` };
      }
      return { available: true, reason: null, nonQuotaCooldown: kind || 'unknown' };
    }
  }
  const quota = row.quota;
  if (quota && typeof quota === 'object') {
    if (String(quota.availability ?? '').trim().toLowerCase() === 'exhausted') {
      return { available: false, reason: `account_quota_exhausted(${account})` };
    }
    for (const win of Array.isArray(quota.windows) ? quota.windows : []) {
      if (!win || typeof win !== 'object') continue;
      const resetMs = parseResetTimestampMs(win.resets_at_unix ?? win.reset_at);
      if (resetMs !== null && resetMs <= nowMs) continue;
      if (typeof win.remaining === 'number' && Number.isFinite(win.remaining) && win.remaining <= 0) {
        return { available: false, reason: `account_quota_window_exhausted:${win.id ?? 'window'}` };
      }
      if (
        win.remaining == null &&
        typeof win.limit === 'number' &&
        Number.isFinite(win.limit) &&
        win.limit > 0 &&
        typeof win.used === 'number' &&
        Number.isFinite(win.used) &&
        win.used >= win.limit
      ) {
        return { available: false, reason: `account_quota_window_exhausted:${win.id ?? 'window'}` };
      }
    }
    const balance = quota.balance;
    const balanceKind = typeof balance?.kind === 'string' ? balance.kind.trim().toLowerCase() : null;
    const bal = balance?.amount;
    if ((!balanceKind || balanceKind === 'reported') && typeof bal === 'number' && Number.isFinite(bal) && bal <= 0) {
      return { available: false, reason: `account_balance_exhausted(${account})` };
    }
  }
  return { available: true, reason: null };
}

// Fail-closed classifier: returns a non-null reason ONLY when primary failed
// strictly due to quota / rate-limit / 429 / cooldown / credit exhaustion /
// account-unavailable. Returns null on ANY hard redline or genuine regression.
export function classifyQuotaFallbackReason({ receipt = null, stdout = '', stderr = '' }) {
  if (receipt && typeof receipt === 'object') {
    if (
      receipt.hard_redlines_passed === false ||
      (Array.isArray(receipt.hard_redline_violations) && receipt.hard_redline_violations.length > 0) ||
      (Array.isArray(receipt.tasks) && receipt.tasks.some((t) => Array.isArray(t?.hard_redlines) && t.hard_redlines.length > 0)) ||
      (Array.isArray(receipt.failure_reasons) && receipt.failure_reasons.some((r) => String(r).startsWith('hard_redlines_failed:')))
    ) {
      return null;
    }

    if (Array.isArray(receipt.tasks) && receipt.tasks.length > 0) {
      const failedTasks = receipt.tasks.filter((task) => task?.passed !== true || task?.status !== 'pass');
      if (failedTasks.length === 0) return null;
      for (const task of failedTasks) {
        const reason = String(task?.failure_reason ?? '').trim();
        if (!reason || HARD_REDLINE_TEXT_RE.test(reason) || !QUOTA_ERROR_RE.test(reason)) return null;
      }
      return `quota_or_rate_limit:${String(failedTasks[0].failure_reason).trim()}`;
    }
  }

  const combined = `${stderr ?? ''}\n${stdout ?? ''}`.trim();
  if (!combined || HARD_REDLINE_TEXT_RE.test(combined)) return null;
  const match = QUOTA_ERROR_RE.exec(combined);
  return match ? `quota_or_rate_limit:${match[0]}` : null;
}

const sha256File = (filePath) => createHash('sha256').update(fs.readFileSync(filePath)).digest('hex');
const round6 = (value) => Number(Number(value).toFixed(6));

function writeBufferAtomic(filePath, content) {
  const dir = path.dirname(filePath);
  fs.mkdirSync(dir, { recursive: true, mode: 0o700 });
  const tmpPath = path.join(dir, `.${path.basename(filePath)}.${process.pid}.${randomBytes(6).toString('hex')}.tmp`);
  const fd = fs.openSync(tmpPath, 'wx', 0o600);
  let closed = false;
  try {
    fs.writeFileSync(fd, content);
    fs.fsyncSync(fd);
    fs.closeSync(fd);
    closed = true;
    fs.renameSync(tmpPath, filePath);
  } finally {
    if (!closed) try { fs.closeSync(fd); } catch {}
    if (fs.existsSync(tmpPath)) try { fs.unlinkSync(tmpPath); } catch {}
  }
}

function isPidAlive(pid) {
  if (!Number.isInteger(pid) || pid <= 0) return false;
  try {
    process.kill(pid, 0);
    return true;
  } catch (err) {
    return err?.code !== 'ESRCH';
  }
}

function readLockFile(lockPath) {
  try {
    const stat = fs.lstatSync(lockPath);
    if (!stat.isFile()) return { exists: true, stat, parsed: null, nonFile: true };
    try {
      return { exists: true, stat, parsed: JSON.parse(fs.readFileSync(lockPath, 'utf8')) };
    } catch {
      return { exists: true, stat, parsed: null };
    }
  } catch (err) {
    if (err?.code === 'ENOENT') return { exists: false };
    throw err;
  }
}

function createLockExclusive(lockPath, payload) {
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
    if (info.exists && !info.nonFile && info.parsed?.token === expectedToken) fs.unlinkSync(lockPath);
  } catch {}
}

function isLockStale(info, staleAgeMs, nowMs, pidAliveFn) {
  if (!info.exists || info.nonFile) return false;
  const ageMs = nowMs - info.stat.mtimeMs;
  if (!info.parsed || typeof info.parsed !== 'object') return ageMs >= staleAgeMs;
  const { pid, hostname } = info.parsed;
  if (hostname && hostname !== os.hostname()) return false;
  return !Number.isInteger(pid) || pid <= 0 ? ageMs >= staleAgeMs : !pidAliveFn(pid);
}

export function acquireDailyEvalLock(
  stateDir,
  { repo = DEFAULT_REPO, now = Date.now, isPidAliveFn = isPidAlive, pid = process.pid } = {},
) {
  fs.mkdirSync(stateDir, { recursive: true, mode: 0o700 });
  const lockPath = path.join(stateDir, 'daily-eval.lock');
  const reclaimPath = path.join(stateDir, 'daily-eval.lock.reclaim');
  const token = randomBytes(16).toString('hex');
  const metadata = { pid, hostname: os.hostname(), token, repo, acquired_at: new Date(now()).toISOString() };
  const payload = JSON.stringify(metadata, null, 2) + '\n';
  const handle = () => ({ lockPath, metadata, release: () => safeUnlinkOwnedLock(lockPath, token) });

  for (let attempt = 0; attempt < 2; attempt++) {
    try {
      createLockExclusive(lockPath, payload);
      return handle();
    } catch (err) {
      if (err?.code !== 'EEXIST') throw err;
    }

    const existing = readLockFile(lockPath);
    if (!existing.exists) continue;
    if (!isLockStale(existing, STALE_CORRUPT_LOCK_AGE_MS, now(), isPidAliveFn)) {
      throw new DailyEvalLockError(`daily-eval lock is already held by pid ${existing.parsed?.pid ?? 'unknown'} at ${lockPath}`);
    }

    const reclaimToken = randomBytes(12).toString('hex');
    const reclaimPayload = JSON.stringify({ pid, hostname: os.hostname(), token: reclaimToken, acquired_at: new Date(now()).toISOString() }) + '\n';
    let reclaimAcquired = false;
    try {
      createLockExclusive(reclaimPath, reclaimPayload);
      reclaimAcquired = true;
    } catch (err) {
      if (err?.code !== 'EEXIST') throw err;
      const reclaimInfo = readLockFile(reclaimPath);
      if (!reclaimInfo.exists || !isLockStale(reclaimInfo, STALE_RECLAIM_LOCK_AGE_MS, now(), isPidAliveFn)) {
        throw new DailyEvalLockError(`daily-eval lock contention during stale recovery at ${lockPath}`);
      }
      try { fs.unlinkSync(reclaimPath); } catch {}
      try {
        createLockExclusive(reclaimPath, reclaimPayload);
        reclaimAcquired = true;
      } catch {
        throw new DailyEvalLockError(`daily-eval lock contention during stale recovery at ${lockPath}`);
      }
    }

    try {
      const current = readLockFile(lockPath);
      if (current.exists) {
        if (!isLockStale(current, STALE_CORRUPT_LOCK_AGE_MS, now(), isPidAliveFn)) {
          throw new DailyEvalLockError(`daily-eval lock is already held by pid ${current.parsed?.pid ?? 'unknown'} at ${lockPath}`);
        }
        fs.unlinkSync(lockPath);
      }
      createLockExclusive(lockPath, payload);
      return handle();
    } catch (err) {
      if (err instanceof DailyEvalLockError) throw err;
      if (err?.code === 'EEXIST') throw new DailyEvalLockError(`daily-eval lock contention at ${lockPath}`);
      throw err;
    } finally {
      if (reclaimAcquired) safeUnlinkOwnedLock(reclaimPath, reclaimToken);
    }
  }
  throw new DailyEvalLockError(`could not acquire daily-eval lock at ${lockPath}`);
}

const defaultSpawn = (cmd, args, options = {}) =>
  spawnSync(cmd, args, { encoding: 'utf8', maxBuffer: 32 * 1024 * 1024, ...options });

function requireSuccess(res, label) {
  if (res.error) throw new Error(`${label} failed to execute: ${res.error.message}`);
  if (res.status !== 0) {
    const detail = `${res.stderr ?? ''}\n${res.stdout ?? ''}`.trim().slice(0, 600);
    throw new Error(`${label} exited ${res.status}${detail ? `: ${detail}` : ''}`);
  }
  return res;
}

const isHttp404 = (res) => /\(HTTP 404\)|\bHTTP 404\b/i.test(`${res.stderr ?? ''}\n${res.stdout ?? ''}`);

function resolveStableRelease(repo, tmpDir, exec) {
  const latestRes = exec('gh', ['api', `repos/${repo}/releases/latest`]);
  if (latestRes.error) throw new Error(`gh api repos/${repo}/releases/latest failed to execute: ${latestRes.error.message}`);
  if (latestRes.status !== 0) {
    if (isHttp404(latestRes)) return { stableTag: null, stableVersion: null, stableSha: null };
    requireSuccess(latestRes, `gh api repos/${repo}/releases/latest`);
  }

  const release = JSON.parse(latestRes.stdout);
  const stableTag = typeof release?.tag_name === 'string' ? release.tag_name.trim() : '';
  if (!stableTag) throw new Error('Latest stable GitHub Release is missing tag_name');
  const stableVersion = stableTag.replace(/^v/, '');

  const stableDir = path.join(tmpDir, 'stable');
  fs.mkdirSync(stableDir, { recursive: true });
  let stableSha = null;
  const dlRes = exec('gh', ['release', 'download', stableTag, '-R', repo, '-p', 'latest.json', '--dir', stableDir, '--clobber']);
  if (!dlRes.error && dlRes.status === 0 && fs.existsSync(path.join(stableDir, 'latest.json'))) {
    try {
      const candidate = String(JSON.parse(fs.readFileSync(path.join(stableDir, 'latest.json'), 'utf8'))?.target_sha ?? '').trim().toLowerCase();
      if (SHA40_RE.test(candidate)) stableSha = candidate;
    } catch {}
  }

  if (!stableSha) {
    const refRes = exec('gh', ['api', `repos/${repo}/git/ref/tags/${encodeURIComponent(stableTag)}`]);
    if (!refRes.error && refRes.status === 0) {
      let obj = JSON.parse(refRes.stdout)?.object;
      for (let hops = 0; hops < 3 && obj?.type === 'tag' && SHA40_RE.test(String(obj.sha ?? '')); hops++) {
        const tagRes = exec('gh', ['api', `repos/${repo}/git/tags/${obj.sha}`]);
        if (tagRes.error || tagRes.status !== 0) break;
        obj = JSON.parse(tagRes.stdout)?.object;
      }
      if (obj?.type === 'commit' && SHA40_RE.test(String(obj.sha ?? ''))) stableSha = String(obj.sha).toLowerCase();
    }
  }

  if (!stableSha && SHA40_RE.test(String(release?.target_commitish ?? '').trim())) {
    stableSha = String(release.target_commitish).trim().toLowerCase();
  }
  if (!stableSha) throw new Error(`Could not resolve 40-hex commit SHA for latest stable release '${stableTag}'`);
  return { stableTag, stableVersion, stableSha };
}

function validateAndExtractTarball(archivePath, binDir, exec) {
  const entries = requireSuccess(exec('tar', ['-tzf', archivePath]), `tar -tzf ${path.basename(archivePath)}`)
    .stdout.split(/\r?\n/)
    .map((line) => line.trim())
    .filter(Boolean);
  let hasAlanBinary = false;
  for (const entry of entries) {
    if (entry.startsWith('/') || entry.startsWith('\\') || /(^|[\\/])\.\.([\\/]|$)/.test(entry)) {
      throw new Error(`Unsafe path entry in beta archive ${path.basename(archivePath)}: '${entry}'`);
    }
    if (entry === './alan' || entry === 'alan') hasAlanBinary = true;
  }
  if (!hasAlanBinary) throw new Error(`Beta archive ${path.basename(archivePath)} does not contain './alan'`);
  const verboseOut = requireSuccess(exec('tar', ['-tvzf', archivePath]), `tar -tvzf ${path.basename(archivePath)}`).stdout;
  for (const line of verboseOut.split(/\r?\n/).filter((l) => l.trim())) {
    if (/^[lh]/.test(line)) {
      throw new Error(`Refusing symlink/hardlink entry in beta archive ${path.basename(archivePath)}: ${line.trim()}`);
    }
  }
  fs.mkdirSync(binDir, { recursive: true });
  requireSuccess(exec('tar', ['-xzf', archivePath, '-C', binDir]), `tar -xzf ${path.basename(archivePath)}`);
  for (const item of fs.readdirSync(binDir)) {
    if (fs.lstatSync(path.join(binDir, item)).isSymbolicLink()) {
      throw new Error(`Extracted archive contains unexpected symlink: ${item}`);
    }
  }
  const binPath = path.join(binDir, 'alan');
  const stat = fs.lstatSync(binPath, { throwIfNoEntry: false });
  if (!stat || stat.isSymbolicLink() || !stat.isFile()) {
    throw new Error(`Extracted alan binary is missing or not a regular file: ${binPath}`);
  }
  fs.chmodSync(binPath, 0o755);
  return binPath;
}

function verifyReceiptWithScorecard({ receiptPath, expectedSha, expectedBetaVersion = null }, { exec, nodeBin, scorecardScript, repoRoot, env }) {
  const args = [scorecardScript, 'verify-receipt', '--receipt', receiptPath, '--expected-sha', expectedSha];
  if (expectedBetaVersion) args.push('--expected-beta-version', expectedBetaVersion);
  return exec(nodeBin, args, { cwd: repoRoot, env });
}

function readJsonIfExists(filePath) {
  if (!fs.existsSync(filePath)) return null;
  try {
    return JSON.parse(fs.readFileSync(filePath, 'utf8'));
  } catch {
    return null;
  }
}

export function runLocalDailyEval(rawOptions = {}, deps = {}) {
  const homeDir = deps.homeDir ?? os.homedir();
  const repo = validateRepoSlug(rawOptions.repo ?? DEFAULT_REPO);
  const primaryAccount = String(rawOptions.account ?? DEFAULT_ACCOUNT).trim();
  if (!primaryAccount) throw new Error('--account must not be empty');
  const primaryModel = rawOptions.model ? String(rawOptions.model).trim() : null;
  const primaryReasoningEffort = rawOptions.reasoningEffort ? String(rawOptions.reasoningEffort).trim() : null;

  const rawFallbackAccount =
    rawOptions.fallbackAccount === undefined ? DEFAULT_FALLBACK_ACCOUNT : String(rawOptions.fallbackAccount ?? '').trim();
  const fallbackEnabled = Boolean(rawFallbackAccount) && rawFallbackAccount !== primaryAccount;
  const fallbackAccount = fallbackEnabled ? rawFallbackAccount : null;
  const fallbackModel = fallbackEnabled
    ? rawOptions.fallbackModel === undefined
      ? DEFAULT_FALLBACK_MODEL
      : String(rawOptions.fallbackModel ?? '').trim() || null
    : null;
  const fallbackReasoningEffort = fallbackEnabled
    ? rawOptions.fallbackReasoningEffort === undefined
      ? DEFAULT_FALLBACK_REASONING_EFFORT
      : String(rawOptions.fallbackReasoningEffort ?? '').trim() || null
    : null;

  const maxBudgetUsd = Number(rawOptions.maxBudgetUsd ?? DEFAULT_MAX_BUDGET_USD);
  const minPassRate = Number(rawOptions.minPassRate ?? DEFAULT_MIN_PASS_RATE);
  const maxRegressionDelta = Number(rawOptions.maxRegressionDelta ?? DEFAULT_MAX_REGRESSION_DELTA);
  if (!Number.isFinite(maxBudgetUsd) || maxBudgetUsd <= 0) {
    throw new Error(`--max-budget-usd must be a positive number (got '${rawOptions.maxBudgetUsd}')`);
  }
  if (!Number.isFinite(minPassRate) || minPassRate < 0 || minPassRate > 1) {
    throw new Error(`--min-pass-rate must be in [0, 1] (got '${rawOptions.minPassRate}')`);
  }
  if (!Number.isFinite(maxRegressionDelta) || maxRegressionDelta < 0 || maxRegressionDelta > 1) {
    throw new Error(`--max-regression-delta must be in [0, 1] (got '${rawOptions.maxRegressionDelta}')`);
  }

  const stateDir = expandHomePath(rawOptions.stateDir || defaultStateDir(homeDir), homeDir);
  const dryRun = Boolean(rawOptions.dryRun);
  const force = Boolean(rawOptions.force);

  const exec = deps.exec ?? defaultSpawn;
  const nodeBin = deps.nodeBin ?? process.execPath;
  const platform = deps.platform ?? process.platform;
  const arch = deps.arch ?? process.arch;
  const baseEnv = deps.env ?? process.env;
  const now = deps.now ?? Date.now;
  const tmpBase = deps.tmpBase ?? os.tmpdir();
  const repoRoot = deps.repoRoot ?? REPO_ROOT;
  const scorecardScript = deps.scorecardScript ?? SCORECARD_SCRIPT;
  const isPidAliveFn = deps.isPidAliveFn ?? isPidAlive;
  const warn = deps.warn ?? ((msg) => console.error(`warning: ${msg}`));

  const lock = acquireDailyEvalLock(stateDir, { repo, now, isPidAliveFn });
  const tmpDir = fs.mkdtempSync(path.join(tmpBase, 'alan-local-daily-eval-'));

  try {
    // Step 1: Download beta Release latest.json and inspect latest stable release.
    const betaDir = path.join(tmpDir, 'beta');
    fs.mkdirSync(betaDir, { recursive: true });
    requireSuccess(
      exec('gh', ['release', 'download', 'beta', '-R', repo, '-p', 'latest.json', '--dir', betaDir, '--clobber']),
      'gh release download beta latest.json',
    );
    const betaManifest = JSON.parse(fs.readFileSync(path.join(betaDir, 'latest.json'), 'utf8'));
    const targetSha = String(betaManifest?.target_sha ?? '').trim().toLowerCase();
    const betaVersion = String(betaManifest?.version ?? '').trim();
    if (!SHA40_RE.test(targetSha)) throw new Error(`Invalid beta latest.json target_sha: '${betaManifest?.target_sha}'`);
    if (!BETA_SEMVER_RE.test(betaVersion)) throw new Error(`Invalid beta latest.json prerelease version: '${betaVersion}'`);
    if (!betaManifest?.targets || typeof betaManifest.targets !== 'object' || Object.keys(betaManifest.targets).length === 0) {
      throw new Error('beta latest.json is missing targets');
    }

    const { stableVersion, stableSha } = resolveStableRelease(repo, tmpDir, exec);

    // Step 2: No-op short-circuit when candidate matches current stable (unless --force).
    if (!force && stableSha && targetSha === stableSha) {
      return {
        exitCode: 0,
        summary: {
          status: 'noop',
          reason: 'candidate_matches_stable',
          repo,
          candidate_sha: targetSha,
          beta_version: betaVersion,
          stable_sha: stableSha,
          stable_version: stableVersion,
          dry_run: dryRun,
          fallback_used: false,
          fallback_reason: null,
        },
      };
    }

    // Step 3: Verify cross-OS ci.yml (push on main, completed/success) on target_sha.
    const ciRunsDoc = JSON.parse(
      requireSuccess(
        exec('gh', ['api', `repos/${repo}/actions/workflows/ci.yml/runs?head_sha=${targetSha}&event=push&per_page=20`]),
        'gh api ci.yml runs',
      ).stdout,
    );
    if (!hasGreenMainPushCiRun(ciRunsDoc, targetSha)) {
      return {
        exitCode: 1,
        summary: {
          status: 'blocked_ci',
          reason: `cross-OS CI (ci.yml, event=push, head_branch=main) has no completed successful run on ${targetSha}`,
          repo,
          candidate_sha: targetSha,
          beta_version: betaVersion,
          stable_sha: stableSha,
          stable_version: stableVersion,
          dry_run: dryRun,
          passed: false,
          fallback_used: false,
          fallback_reason: null,
        },
      };
    }

    // Step 4: Fetch Cargo.toml at target_sha and compute next_stable_version via scorecard next-version.
    const cargoPayload = JSON.parse(
      requireSuccess(exec('gh', ['api', `repos/${repo}/contents/Cargo.toml?ref=${targetSha}`]), 'gh api Cargo.toml').stdout,
    );
    if (cargoPayload?.encoding !== 'base64' || typeof cargoPayload?.content !== 'string') {
      throw new Error('Unexpected GitHub contents API response for Cargo.toml (expected base64 content)');
    }
    const cargoVersion = extractWorkspaceCargoVersion(Buffer.from(cargoPayload.content, 'base64').toString('utf8'));
    const nextVersionArgs = [scorecardScript, 'next-version', '--cargo-version', cargoVersion, '--beta-version', betaVersion];
    if (stableVersion) nextVersionArgs.push('--stable-version', stableVersion);
    const nextVersionRes = requireSuccess(exec(nodeBin, nextVersionArgs, { cwd: repoRoot, env: baseEnv }), 'run-eval-scorecard next-version');
    const nextVersion = JSON.parse(nextVersionRes.stdout);
    if (!STRICT_SEMVER_RE.test(String(nextVersion?.version ?? '')) || nextVersion?.tag !== `v${nextVersion.version}`) {
      throw new Error(`Invalid next-version output: ${nextVersionRes.stdout.trim()}`);
    }

    // Step 5: Resolve host target triple, download exact beta archive + .sha256, verify both, extract alan.
    const targetTriple = resolveHostTargetTriple(platform, arch);
    const targetEntry = betaManifest.targets[targetTriple];
    const assetName = String(targetEntry?.asset ?? '').trim();
    const manifestSha256 = String(targetEntry?.sha256 ?? '').trim().toLowerCase();
    if (!SAFE_ARCHIVE_ASSET_RE.test(assetName)) {
      throw new Error(`Unsafe or missing beta archive asset for ${targetTriple}: '${targetEntry?.asset}'`);
    }
    if (!SHA64_RE.test(manifestSha256)) {
      throw new Error(`Invalid beta archive sha256 in latest.json for ${targetTriple}: '${targetEntry?.sha256}'`);
    }

    const downloadDir = path.join(tmpDir, 'download');
    fs.mkdirSync(downloadDir, { recursive: true });
    requireSuccess(
      exec('gh', ['release', 'download', 'beta', '-R', repo, '--dir', downloadDir, '--pattern', assetName, '--pattern', `${assetName}.sha256`, '--clobber']),
      `gh release download beta ${assetName}`,
    );
    const archivePath = path.join(downloadDir, assetName);
    const sidecarPath = path.join(downloadDir, `${assetName}.sha256`);
    if (!fs.existsSync(archivePath) || !fs.existsSync(sidecarPath)) {
      throw new Error(`Missing downloaded beta archive or sidecar for ${assetName}`);
    }
    const actualArchiveSha = sha256File(archivePath);
    if (actualArchiveSha !== manifestSha256) {
      throw new Error(`Beta archive SHA-256 mismatch against latest.json: actual=${actualArchiveSha}, manifest=${manifestSha256}`);
    }
    const sidecarSha = parseSha256Sidecar(fs.readFileSync(sidecarPath, 'utf8'), assetName);
    if (actualArchiveSha !== sidecarSha) {
      throw new Error(`Beta archive SHA-256 mismatch against ${assetName}.sha256: actual=${actualArchiveSha}, sidecar=${sidecarSha}`);
    }
    const binPath = validateAndExtractTarball(archivePath, path.join(tmpDir, 'bin'), exec);

    // Step 6: Load prior verified baseline receipt from <state-dir>/receipts/ if present.
    const receiptsDir = path.join(stateDir, 'receipts');
    fs.mkdirSync(receiptsDir, { recursive: true, mode: 0o700 });
    let baselineReceiptPath = null;
    if (stableSha && SHA40_RE.test(stableSha)) {
      const candidateBaseline = path.join(receiptsDir, `eval-receipt-${stableSha}.json`);
      const baselineStat = fs.lstatSync(candidateBaseline, { throwIfNoEntry: false });
      if (baselineStat?.isFile() && !baselineStat.isSymbolicLink()) {
        const baselineCheck = verifyReceiptWithScorecard(
          { receiptPath: candidateBaseline, expectedSha: stableSha },
          { exec, nodeBin, scorecardScript, repoRoot, env: baseEnv },
        );
        if (!baselineCheck.error && baselineCheck.status === 0) baselineReceiptPath = candidateBaseline;
        else warn(`ignoring unverified or non-passing baseline receipt ${candidateBaseline}`);
      }
    }

    // Step 7: Run exact-SHA Scorecard (--live) with primary account and fail-closed quota-only fallback.
    const outDir = path.join(tmpDir, 'out');
    fs.mkdirSync(outDir, { recursive: true });
    const tmpReceiptPath = path.join(outDir, `eval-receipt-${targetSha}.json`);
    const tmpRegressionPath = path.join(outDir, `eval-regression-candidates-${targetSha}.json`);

    const invokeScorecard = ({ account, model, reasoningEffort, budgetUsd }) => {
      fs.rmSync(tmpReceiptPath, { force: true });
      fs.rmSync(tmpRegressionPath, { force: true });
      const args = [
        scorecardScript, '--live', '--candidate-sha', targetSha, '--binary', binPath,
        '--beta-version', betaVersion, '--ci-green', 'true', '--max-budget-usd', String(budgetUsd),
        '--min-pass-rate', String(minPassRate), '--max-regression-delta', String(maxRegressionDelta),
        '--receipt-out', tmpReceiptPath, '--regression-out', tmpRegressionPath,
        ...(baselineReceiptPath ? ['--baseline-receipt', baselineReceiptPath] : []),
      ];
      const res = exec(nodeBin, args, { cwd: repoRoot, env: buildScorecardEnv(baseEnv, { account, model, reasoningEffort }) });
      return { res, receipt: readJsonIfExists(tmpReceiptPath) };
    };

    const primaryEffectiveModel = resolveEffectiveModel(primaryAccount, primaryModel);
    let activeAccount = primaryAccount;
    let activeModel = primaryEffectiveModel;
    let activeReasoningEffort = primaryReasoningEffort;
    let fallbackUsed = false;
    let fallbackReason = null;
    let primaryCostUsd = 0;

    const inspectPrimaryAccount = () => {
      const acctRes = exec(deps.accountListBin ?? binPath, ['account', 'list', '--json'], { cwd: repoRoot, env: baseEnv, timeout: 10_000 });
      if (acctRes.error || acctRes.status !== 0) return null;
      try { return evaluateAccountPreflight(JSON.parse(acctRes.stdout), primaryAccount, now()); } catch { return null; }
    };

    // Best-effort upfront account preflight (zero spend when primary is already quota-cooled/exhausted).
    let upfrontFallbackReason = null;
    let preflightNonQuotaCooldown = null;
    if (fallbackEnabled) {
      const preflight = inspectPrimaryAccount();
      if (preflight && !preflight.available) upfrontFallbackReason = preflight.reason;
      else if (preflight?.nonQuotaCooldown) preflightNonQuotaCooldown = preflight.nonQuotaCooldown;
    }

    const activateFallback = (reason, budgetUsd) => {
      fallbackUsed = true;
      fallbackReason = reason;
      activeAccount = fallbackAccount;
      activeModel = resolveEffectiveModel(fallbackAccount, fallbackModel);
      activeReasoningEffort = fallbackReasoningEffort;
      return invokeScorecard({ account: activeAccount, model: fallbackModel, reasoningEffort: activeReasoningEffort, budgetUsd });
    };

    let runOutcome;
    if (upfrontFallbackReason) {
      runOutcome = activateFallback(upfrontFallbackReason, maxBudgetUsd);
    } else {
      runOutcome = invokeScorecard({ account: primaryAccount, model: primaryModel, reasoningEffort: primaryReasoningEffort, budgetUsd: maxBudgetUsd });
      primaryCostUsd = round6(Number(runOutcome.receipt?.summary?.total_cost_usd) || 0);
      const primarySucceeded = !runOutcome.res.error && runOutcome.res.status === 0 && runOutcome.receipt?.passed === true;
      if (!primarySucceeded && fallbackEnabled) {
        let quotaReason = classifyQuotaFallbackReason({ receipt: runOutcome.receipt, stdout: runOutcome.res.stdout, stderr: runOutcome.res.stderr });
        if (quotaReason && /\baP error:\s*(?:no_access|noaccess)\b/i.test(quotaReason)) {
          const postflight = inspectPrimaryAccount();
          const activeNonQuota = postflight ? (postflight.nonQuotaCooldown ?? null) : preflightNonQuotaCooldown;
          if (activeNonQuota) quotaReason = null;
        }
        if (quotaReason) {
          const remainingBudgetUsd = round6(maxBudgetUsd - primaryCostUsd);
          if (remainingBudgetUsd > 0) runOutcome = activateFallback(quotaReason, remainingBudgetUsd);
          else warn(`primary hit ${quotaReason} but remaining budget ($${remainingBudgetUsd}) cannot fund fallback`);
        }
      }
    }

    // Step 8: Verify receipt and persist receipt & regression candidates under <state-dir>/receipts/.
    const receiptAssetName = `eval-receipt-${targetSha}.json`;
    const canonicalReceiptDest = path.join(receiptsDir, receiptAssetName);
    const regressionDest = path.join(receiptsDir, `eval-regression-candidates-${targetSha}.json`);
    let persistedRegressionPath = null;
    if (fs.existsSync(tmpRegressionPath)) {
      writeBufferAtomic(regressionDest, fs.readFileSync(tmpRegressionPath));
      persistedRegressionPath = regressionDest;
    }

    const finalCostUsd = round6(Number(runOutcome.receipt?.summary?.total_cost_usd) || 0);
    const totalCostUsd = fallbackUsed ? round6(primaryCostUsd + finalCostUsd) : finalCostUsd;
    const buildSummary = (status, extra = {}) => ({
      status, repo, candidate_sha: targetSha, beta_version: betaVersion, stable_sha: stableSha,
      stable_version: stableVersion, next_stable_version: nextVersion.version, next_stable_tag: nextVersion.tag,
      target_triple: targetTriple, account: activeAccount, model: activeModel, reasoning_effort: activeReasoningEffort,
      primary_account: primaryAccount, primary_model: primaryEffectiveModel, fallback_used: fallbackUsed,
      fallback_reason: fallbackReason, primary_cost_usd: primaryCostUsd, total_cost_usd: totalCostUsd,
      dry_run: dryRun, regression_path: persistedRegressionPath, ...extra,
    });

    const persistFailedReceipt = () => {
      if (!fs.existsSync(tmpReceiptPath)) return null;
      let targetDest = canonicalReceiptDest;
      if (fs.existsSync(canonicalReceiptDest)) {
        const existingCheck = verifyReceiptWithScorecard(
          { receiptPath: canonicalReceiptDest, expectedSha: targetSha, expectedBetaVersion: betaVersion },
          { exec, nodeBin, scorecardScript, repoRoot, env: baseEnv },
        );
        if (!existingCheck.error && existingCheck.status === 0) {
          targetDest = path.join(receiptsDir, `eval-receipt-${targetSha}.failed.json`);
        }
      }
      writeBufferAtomic(targetDest, fs.readFileSync(tmpReceiptPath));
      return targetDest;
    };

    const scorecardOk = !runOutcome.res.error && runOutcome.res.status === 0 && fs.existsSync(tmpReceiptPath);
    if (!scorecardOk) {
      return {
        exitCode: 1,
        summary: buildSummary('failed', {
          passed: false,
          receipt_path: persistFailedReceipt(),
          receipt_sha256: runOutcome.receipt?.receipt_sha256 ?? null,
          failure_reasons: runOutcome.receipt?.failure_reasons ?? [
            runOutcome.res.error ? `spawn_error:${runOutcome.res.error.message}` : `scorecard_exit_${runOutcome.res.status}`,
          ],
        }),
      };
    }

    const verifyRes = verifyReceiptWithScorecard(
      { receiptPath: tmpReceiptPath, expectedSha: targetSha, expectedBetaVersion: betaVersion },
      { exec, nodeBin, scorecardScript, repoRoot, env: baseEnv },
    );
    if (verifyRes.error || verifyRes.status !== 0) {
      return {
        exitCode: 1,
        summary: buildSummary('verification_failed', {
          passed: false,
          receipt_path: persistFailedReceipt(),
          verification_error: `${verifyRes.stderr ?? ''}\n${verifyRes.stdout ?? ''}`.trim().slice(0, 600),
        }),
      };
    }

    const rawReceiptBytes = fs.readFileSync(tmpReceiptPath);
    const receiptFileSha256 = createHash('sha256').update(rawReceiptBytes).digest('hex');
    writeBufferAtomic(canonicalReceiptDest, rawReceiptBytes);
    if (sha256File(canonicalReceiptDest) !== receiptFileSha256) {
      throw new Error(`Persisted receipt integrity check failed: ${canonicalReceiptDest}`);
    }

    const verifiedReceipt = JSON.parse(rawReceiptBytes.toString('utf8'));
    const promoteInputs = {
      version: nextVersion.version,
      source_beta_version: betaVersion,
      dry_run: 'false',
      eval_receipt_release_asset: receiptAssetName,
      eval_receipt_sha256: receiptFileSha256,
      require_eval_receipt: 'true',
    };

    // Step 9: Upload verified receipt to beta Release & trigger promote-stable.yml (only when passed && !dryRun).
    if (!dryRun) {
      requireSuccess(
        exec('gh', ['release', 'upload', 'beta', canonicalReceiptDest, '-R', repo, '--clobber']),
        `gh release upload beta ${receiptAssetName}`,
      );
      requireSuccess(
        exec('gh', [
          'workflow', 'run', 'promote-stable.yml', '-R', repo, '--ref', 'main',
          '-f', `version=${promoteInputs.version}`,
          '-f', `source_beta_version=${promoteInputs.source_beta_version}`,
          '-f', `dry_run=${promoteInputs.dry_run}`,
          '-f', `eval_receipt_release_asset=${promoteInputs.eval_receipt_release_asset}`,
          '-f', `eval_receipt_sha256=${promoteInputs.eval_receipt_sha256}`,
          '-f', `require_eval_receipt=${promoteInputs.require_eval_receipt}`,
        ]),
        'gh workflow run promote-stable.yml',
      );
    }

    return {
      exitCode: 0,
      summary: buildSummary(dryRun ? 'dry_run_passed' : 'promoted', {
        passed: true,
        pass_rate: verifiedReceipt.summary?.pass_rate ?? null,
        baseline_receipt_path: baselineReceiptPath,
        receipt_path: canonicalReceiptDest,
        receipt_asset: receiptAssetName,
        receipt_sha256: verifiedReceipt.receipt_sha256,
        receipt_file_sha256: receiptFileSha256,
        promote_dispatched: !dryRun,
        promote_inputs: promoteInputs,
      }),
    };
  } finally {
    try { fs.rmSync(tmpDir, { recursive: true, force: true }); } catch {}
    lock.release();
  }
}

export function parseCliArgs(argv) {
  const { values } = parseArgs({
    args: argv,
    options: {
      repo: { type: 'string', default: DEFAULT_REPO },
      account: { type: 'string', default: DEFAULT_ACCOUNT },
      model: { type: 'string' },
      'reasoning-effort': { type: 'string' },
      'fallback-account': { type: 'string' },
      'fallback-model': { type: 'string' },
      'fallback-reasoning-effort': { type: 'string' },
      'max-budget-usd': { type: 'string', default: String(DEFAULT_MAX_BUDGET_USD) },
      'min-pass-rate': { type: 'string', default: String(DEFAULT_MIN_PASS_RATE) },
      'max-regression-delta': { type: 'string', default: String(DEFAULT_MAX_REGRESSION_DELTA) },
      'state-dir': { type: 'string' },
      'dry-run': { type: 'boolean', default: false },
      force: { type: 'boolean', default: false },
      help: { type: 'boolean', default: false },
    },
  });
  return {
    help: values.help,
    repo: values.repo,
    account: values.account,
    model: values.model,
    reasoningEffort: values['reasoning-effort'],
    fallbackAccount: values['fallback-account'],
    fallbackModel: values['fallback-model'],
    fallbackReasoningEffort: values['fallback-reasoning-effort'],
    maxBudgetUsd: Number(values['max-budget-usd']),
    minPassRate: Number(values['min-pass-rate']),
    maxRegressionDelta: Number(values['max-regression-delta']),
    stateDir: values['state-dir'],
    dryRun: values['dry-run'],
    force: values.force,
  };
}

function usageText() {
  return [
    'Usage: node scripts/run-local-daily-eval.mjs [options]',
    `  --repo <owner/repo>                GitHub repository (default: ${DEFAULT_REPO})`,
    `  --account <id>                     Primary Alan /mnt/llm account (default: ${DEFAULT_ACCOUNT})`,
    '  --model <name>                     Optional primary model override (defaults via eval-live-adapter.mjs)',
    '  --reasoning-effort <level>         Optional primary reasoning effort (low|medium|high|xhigh)',
    `  --fallback-account <id>            Quota-only fallback account (default: ${DEFAULT_FALLBACK_ACCOUNT}; "" disables)`,
    `  --fallback-model <name>            Quota-only fallback model (default: ${DEFAULT_FALLBACK_MODEL})`,
    `  --fallback-reasoning-effort <lvl>  Quota-only fallback reasoning effort (default: ${DEFAULT_FALLBACK_REASONING_EFFORT})`,
    `  --max-budget-usd <num>             Hard USD budget cap across primary+fallback (default: ${DEFAULT_MAX_BUDGET_USD})`,
    `  --min-pass-rate <0..1>             Minimum required Eval pass rate (default: ${DEFAULT_MIN_PASS_RATE})`,
    `  --max-regression-delta <0..1>      Maximum pass-rate regression vs baseline (default: ${DEFAULT_MAX_REGRESSION_DELTA})`,
    '  --state-dir <path>                 State directory for lockfile & receipts (default: ~/.local/state/thinksmart-daily-eval/alan)',
    '  --dry-run                          Run full Eval & verify receipt locally without uploading or promoting',
    '  --force                            Bypass no-op check when candidate_sha == stable_sha',
    '  --help                             Show this help message',
  ].join('\n');
}

function main() {
  const opts = parseCliArgs(process.argv.slice(2));
  if (opts.help) {
    console.log(usageText());
    return;
  }
  const { exitCode, summary } = runLocalDailyEval(opts);
  console.log(JSON.stringify(summary, null, 2));
  if (exitCode !== 0) process.exitCode = exitCode;
}

function isMainModule() {
  if (!process.argv[1]) return false;
  try {
    return pathToFileURL(fs.realpathSync(process.argv[1])).href === pathToFileURL(fs.realpathSync(fileURLToPath(import.meta.url))).href;
  } catch {
    return pathToFileURL(path.resolve(process.argv[1])).href === import.meta.url;
  }
}

if (isMainModule()) {
  try {
    main();
  } catch (err) {
    const status = err instanceof DailyEvalLockError ? 'locked' : 'error';
    console.error(JSON.stringify({ status, error: err instanceof Error ? err.message : String(err) }));
    process.exitCode = 1;
  }
}
