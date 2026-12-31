// Git execution hygiene, core-path classification, warm Cargo target helpers,
// and optional GitHub App installation-token push authentication for the
// local single-writer Merge Queue.
import crypto from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawnSync } from 'node:child_process';
import { fileURLToPath, pathToFileURL } from 'node:url';

export const DEFAULT_GITHUB_API_URL = 'https://api.github.com';
export const DEFAULT_MERGE_QUEUE_ENV_RELPATH = path.join('.config', 'thinksmart', 'merge-queue.env');
const GIT_MODULE_PATH = fileURLToPath(import.meta.url);

export const MAX_BATCH_SIZE = 3;
export const DEFAULT_REMOTE = 'origin';
export const DEFAULT_MAIN_BRANCH = 'main';
export const MAX_PUSH_RETRIES = 3;
export const DEFAULT_GATE_CMD = 'node scripts/merge-queue/layer_b.mjs';

export const CORE_PATH_PREFIXES = Object.freeze([
  'crates/kernel/',
  'crates/agent-engine/',
  'crates/os-host/',
  'crates/llm/',
  'crates/llmfs/',
  'crates/routefs/',
  '.github/workflows/',
  'scripts/merge-queue/',
]);

export const CORE_EXACT_FILES = Object.freeze([
  'Cargo.toml',
  'Cargo.lock',
  'scripts/merge-queue.mjs',
  'scripts/blind-review.mjs',
]);

const GIT_ENV_OVERRIDES = [
  'GIT_DIR',
  'GIT_WORK_TREE',
  'GIT_INDEX_FILE',
  'GIT_COMMON_DIR',
  'GIT_OBJECT_DIRECTORY',
  'GIT_ALTERNATE_OBJECT_DIRECTORIES',
  'GIT_PREFIX',
];

export function cleanGitEnv(baseEnv = process.env) {
  const env = { ...baseEnv };
  for (const key of GIT_ENV_OVERRIDES) delete env[key];
  return env;
}

export function runGit(cwd, args, { allowFail = false, env } = {}) {
  const result = spawnSync('git', ['-C', cwd, ...args], {
    env: cleanGitEnv(env),
    encoding: 'utf8',
    maxBuffer: 64 * 1024 ** 2,
  });
  if (result.error) throw result.error;
  if (result.status !== 0 && !allowFail) {
    const detail = (result.stderr || result.stdout || '').trim();
    throw new Error(`git ${args.join(' ')} failed (exit ${result.status}): ${detail}`);
  }
  return {
    ok: result.status === 0,
    status: result.status ?? 1,
    stdout: result.stdout ?? '',
    stderr: result.stderr ?? '',
  };
}

export function gitOut(cwd, args) {
  return runGit(cwd, args).stdout.trim();
}

export function assertSafeGitName(label, value) {
  if (typeof value !== 'string' || !value.trim() || value.startsWith('-')) {
    throw new Error(`invalid ${label}: ${JSON.stringify(value)}`);
  }
}

export function resolveRepoRoot(repoPath = process.cwd()) {
  const resolved = fs.realpathSync.native(path.resolve(repoPath));
  return fs.realpathSync.native(gitOut(resolved, ['rev-parse', '--show-toplevel']));
}

export function resolveRepoCommonDir(repoRoot) {
  return fs.realpathSync.native(
    gitOut(repoRoot, ['rev-parse', '--path-format=absolute', '--git-common-dir']),
  );
}

export function normalizeRepoPath(rawPath) {
  return rawPath.replaceAll('\\', '/').replace(/^(?:\.\/)+/, '');
}

export function isCorePath(rawPath) {
  const normalized = normalizeRepoPath(rawPath);
  if (CORE_EXACT_FILES.includes(normalized)) return true;
  return CORE_PATH_PREFIXES.some((prefix) => normalized.startsWith(prefix));
}

export function classifyChangedPaths(files) {
  const changedFiles = [...new Set(files.map(normalizeRepoPath).filter(Boolean))].sort();
  const corePaths = changedFiles.filter(isCorePath);
  const isCore = corePaths.length > 0;
  return {
    is_core: isCore,
    batch_limit: isCore ? 1 : MAX_BATCH_SIZE,
    max_batch_size: MAX_BATCH_SIZE,
    core_paths: corePaths,
    changed_files: changedFiles,
  };
}

export function resolveCommit(repoRoot, ref, label = 'ref') {
  assertSafeGitName(label, ref);
  const res = runGit(repoRoot, ['rev-parse', '--verify', '--end-of-options', `${ref}^{commit}`], {
    allowFail: true,
  });
  if (!res.ok) {
    throw new Error(`${label} '${ref}' does not resolve to a commit`);
  }
  return res.stdout.trim();
}

export function resolveMergeBase(repoRoot, a, b) {
  const res = runGit(repoRoot, ['merge-base', a, b], { allowFail: true });
  return res.ok && res.stdout.trim() ? res.stdout.trim() : null;
}

export function isAncestor(repoRoot, ancestorSha, descendantSha) {
  return runGit(repoRoot, ['merge-base', '--is-ancestor', ancestorSha, descendantSha], {
    allowFail: true,
  }).ok;
}

export function classifyRange(repoRoot, baseRef, headRef) {
  const baseSha = resolveCommit(repoRoot, baseRef, 'base');
  const headSha = resolveCommit(repoRoot, headRef, 'head');
  const mergeBase = resolveMergeBase(repoRoot, baseSha, headSha);
  if (!mergeBase) {
    throw new Error(`could not determine merge-base between ${baseRef} and ${headRef}`);
  }
  const diffOut = runGit(repoRoot, [
    'diff',
    '-z',
    '--name-only',
    '--no-renames',
    `${mergeBase}..${headSha}`,
  ]).stdout;
  const classification = classifyChangedPaths(diffOut.split('\0').filter(Boolean));
  return {
    base_ref: baseRef,
    base_sha: baseSha,
    head_ref: headRef,
    head_sha: headSha,
    merge_base: mergeBase,
    ...classification,
  };
}

export function fetchRemoteMain(repoRoot, remote, mainBranch) {
  runGit(repoRoot, [
    'fetch',
    '--no-tags',
    remote,
    `+refs/heads/${mainBranch}:refs/remotes/${remote}/${mainBranch}`,
  ]);
  return resolveCommit(repoRoot, `refs/remotes/${remote}/${mainBranch}`, `${remote}/${mainBranch}`);
}

export function resetWorktreeClean(worktreeDir, sha) {
  runGit(worktreeDir, ['cherry-pick', '--abort'], { allowFail: true });
  runGit(worktreeDir, ['reset', '--hard', sha]);
  runGit(worktreeDir, ['clean', '-fdx']);
}

export function gitCommitterArgs(worktreeDir) {
  const args = ['-c', 'commit.gpgsign=false', '-c', 'core.hooksPath=/dev/null'];
  const nameRes = runGit(worktreeDir, ['config', '--get', 'user.name'], { allowFail: true });
  if (!nameRes.ok || !nameRes.stdout.trim()) args.push('-c', 'user.name=alan-merge-queue');
  const emailRes = runGit(worktreeDir, ['config', '--get', 'user.email'], { allowFail: true });
  if (!emailRes.ok || !emailRes.stdout.trim()) args.push('-c', 'user.email=merge-queue@alan.local');
  return args;
}

export function commitParents(repoRoot, sha) {
  const line = gitOut(repoRoot, ['rev-list', '--parents', '-n', '1', sha]);
  return line.split(/\s+/).slice(1).filter(Boolean);
}

export function listUnmergedFiles(worktreeDir) {
  const out = runGit(worktreeDir, ['diff', '--name-only', '--diff-filter=U'], {
    allowFail: true,
  }).stdout;
  return out
    .split('\n')
    .map((line) => line.trim())
    .filter(Boolean);
}

export function resolveWarmCargoTargetDir(repoRoot, env) {
  if (env.CARGO_TARGET_DIR) return env.CARGO_TARGET_DIR;
  const manifest = path.join(repoRoot, 'Cargo.toml');
  if (fs.existsSync(manifest)) {
    const res = spawnSync(
      'cargo',
      ['metadata', '--manifest-path', manifest, '--no-deps', '--locked', '--offline', '--format-version', '1'],
      { cwd: repoRoot, env, encoding: 'utf8', maxBuffer: 16 * 1024 ** 2 },
    );
    if (!res.error && res.status === 0) {
      try {
        const meta = JSON.parse(res.stdout);
        if (typeof meta?.target_directory === 'string' && path.isAbsolute(meta.target_directory)) {
          return meta.target_directory;
        }
      } catch {
        // Fall back to <repoRoot>/target if cargo metadata output is malformed.
      }
    }
  }
  return path.join(repoRoot, 'target');
}

export function redactSecrets(text, secrets = []) {
  let out = String(text ?? '');
  for (const raw of secrets) {
    const secret = typeof raw === 'string' ? raw : '';
    if (!secret) continue;
    out = out.split(secret).join('[REDACTED]');
    const encoded = encodeURIComponent(secret);
    if (encoded && encoded !== secret) {
      out = out.split(encoded).join('[REDACTED]');
    }
  }
  return out;
}

export function parseDotEnv(text) {
  const vars = {};
  for (const rawLine of String(text ?? '').split(/\r?\n/)) {
    const line = rawLine.trim();
    if (!line || line.startsWith('#')) continue;
    const withoutExport = line.startsWith('export ') ? line.slice('export '.length).trim() : line;
    const eq = withoutExport.indexOf('=');
    if (eq <= 0) continue;
    const key = withoutExport.slice(0, eq).trim();
    if (!/^[A-Za-z_][A-Za-z0-9_]*$/.test(key)) continue;
    let value = withoutExport.slice(eq + 1).trim();
    if (value.length >= 2 && value.startsWith('"') && value.endsWith('"')) {
      value = value.slice(1, -1).replace(/\\"/g, '"').replace(/\\\\/g, '\\');
    } else if (value.length >= 2 && value.startsWith("'") && value.endsWith("'")) {
      value = value.slice(1, -1);
    }
    vars[key] = value;
  }
  return vars;
}

function expandLeadingTilde(filePath, homeDir) {
  if (filePath === '~') return homeDir;
  if (filePath.startsWith('~/')) return path.join(homeDir, filePath.slice(2));
  return filePath;
}

export function loadMergeQueueAppConfig(env = process.env, options = {}) {
  if (env?.MERGE_QUEUE_APP_AUTH === '0') return null;

  const homeDir = options.homeDir ?? (env?.HOME?.trim() || os.homedir());
  let envFilePath = null;
  if (options.envFile !== null) {
    if (options.envFile !== undefined) {
      envFilePath = options.envFile;
    } else {
      const hasEnvFileKey =
        env != null &&
        (Object.hasOwn(env, 'MERGE_QUEUE_ENV_FILE') || Object.hasOwn(env, 'MERGE_QUEUE_APP_ENV_FILE'));
      if (hasEnvFileKey) {
        const rawEnvFile = Object.hasOwn(env, 'MERGE_QUEUE_ENV_FILE')
          ? env.MERGE_QUEUE_ENV_FILE
          : env.MERGE_QUEUE_APP_ENV_FILE;
        const trimmed = typeof rawEnvFile === 'string' ? rawEnvFile.trim() : '';
        envFilePath = trimmed ? path.resolve(expandLeadingTilde(trimmed, homeDir)) : null;
      } else {
        envFilePath = path.join(homeDir, DEFAULT_MERGE_QUEUE_ENV_RELPATH);
      }
    }
  }

  let fileVars = {};
  if (envFilePath && fs.existsSync(envFilePath) && fs.statSync(envFilePath).isFile()) {
    fileVars = parseDotEnv(fs.readFileSync(envFilePath, 'utf8'));
  }

  const pick = (key) => {
    const explicit = env?.[key];
    if (typeof explicit === 'string' && explicit.trim()) return explicit.trim();
    const fromFile = fileVars[key];
    if (typeof fromFile === 'string' && fromFile.trim()) return fromFile.trim();
    return '';
  };

  const appId = pick('MERGE_QUEUE_APP_ID');
  const rawKeyPath = pick('MERGE_QUEUE_APP_PRIVATE_KEY_PATH');
  const rawKeychainService = pick('MERGE_QUEUE_APP_KEYCHAIN_SERVICE');
  const rawKeychainAccount = pick('MERGE_QUEUE_APP_KEYCHAIN_ACCOUNT');
  if (!appId && !rawKeyPath && !rawKeychainService && !rawKeychainAccount) return null;
  if (!appId) {
    throw new Error(
      'incomplete GitHub App merge-queue config: MERGE_QUEUE_APP_ID must be set when private key or keychain auth is configured',
    );
  }
  if (!rawKeyPath && !rawKeychainService) {
    throw new Error(
      'incomplete GitHub App merge-queue config: MERGE_QUEUE_APP_ID requires MERGE_QUEUE_APP_PRIVATE_KEY_PATH or MERGE_QUEUE_APP_KEYCHAIN_SERVICE',
    );
  }
  if (!/^[A-Za-z0-9._-]+$/.test(appId)) {
    throw new Error(`invalid MERGE_QUEUE_APP_ID: ${JSON.stringify(appId)}`);
  }

  let keySource = 'file';
  let privateKeyPath = null;
  let keychainService = null;
  let keychainAccount = null;

  if (rawKeyPath) {
    privateKeyPath = path.resolve(expandLeadingTilde(rawKeyPath, homeDir));
    if (!fs.existsSync(privateKeyPath) || !fs.statSync(privateKeyPath).isFile()) {
      throw new Error(`MERGE_QUEUE_APP_PRIVATE_KEY_PATH does not exist or is not a file: ${privateKeyPath}`);
    }
  } else {
    const platform = options.platform ?? process.platform;
    if (platform !== 'darwin') {
      throw new Error(
        `MERGE_QUEUE_APP_KEYCHAIN_SERVICE is only supported on macOS (darwin), not ${platform}; configure MERGE_QUEUE_APP_PRIVATE_KEY_PATH instead`,
      );
    }
    if (/[\0\r\n]/.test(rawKeychainService) || rawKeychainService.startsWith('-')) {
      throw new Error(`invalid MERGE_QUEUE_APP_KEYCHAIN_SERVICE: ${JSON.stringify(rawKeychainService)}`);
    }
    const resolvedAccount = rawKeychainAccount || appId;
    if (/[\0\r\n]/.test(resolvedAccount) || resolvedAccount.startsWith('-')) {
      throw new Error(`invalid MERGE_QUEUE_APP_KEYCHAIN_ACCOUNT: ${JSON.stringify(resolvedAccount)}`);
    }
    keySource = 'keychain';
    keychainService = rawKeychainService;
    keychainAccount = resolvedAccount;
  }

  const installationId = pick('MERGE_QUEUE_APP_INSTALLATION_ID') || null;
  if (installationId !== null && !/^\d+$/.test(installationId)) {
    throw new Error(`invalid MERGE_QUEUE_APP_INSTALLATION_ID: ${JSON.stringify(installationId)}`);
  }

  const apiUrl = (pick('MERGE_QUEUE_GITHUB_API_URL') || DEFAULT_GITHUB_API_URL).replace(/\/+$/, '');
  return {
    appId,
    keySource,
    privateKeyPath,
    keychainService,
    keychainAccount,
    installationId,
    apiUrl,
    envFilePath,
  };
}

export function decodeGitHubAppPrivateKeyPem(rawMaterial) {
  const trimmed = typeof rawMaterial === 'string' ? rawMaterial.trim() : '';
  if (!trimmed) {
    throw new Error('GitHub App private key material is empty');
  }

  let pem;
  if (trimmed.includes('-----BEGIN ') && trimmed.includes('PRIVATE KEY-----')) {
    pem = trimmed.replace(/\r\n/g, '\n');
  } else {
    const compact = trimmed.replace(/\s+/g, '');
    if (!/^[A-Za-z0-9+/]+=*$/.test(compact) || compact.length % 4 === 1) {
      throw new Error('GitHub App private key material is neither raw PEM nor valid base64-encoded PEM');
    }
    const decoded = Buffer.from(compact, 'base64').toString('utf8').trim().replace(/\r\n/g, '\n');
    if (!decoded.includes('-----BEGIN ') || !decoded.includes('PRIVATE KEY-----')) {
      throw new Error('decoded GitHub App private key material is not a valid PEM private key');
    }
    pem = decoded;
  }

  let keyObj;
  try {
    keyObj = crypto.createPrivateKey(pem);
  } catch {
    throw new Error('invalid GitHub App private key PEM: failed to parse private key');
  }
  if (keyObj.asymmetricKeyType !== 'rsa') {
    throw new Error(
      `invalid GitHub App private key PEM: expected RSA private key, got ${keyObj.asymmetricKeyType ?? 'unknown'}`,
    );
  }
  return pem;
}

export function readGitHubAppPrivateKeyFromKeychain({
  service,
  account,
  platform = process.platform,
  env = process.env,
  securityBin = 'security',
}) {
  if (platform !== 'darwin') {
    throw new Error(
      `macOS Keychain lookup for MERGE_QUEUE_APP_KEYCHAIN_SERVICE is unsupported on platform ${platform}`,
    );
  }
  const safeService = typeof service === 'string' ? service.trim() : '';
  const safeAccount = typeof account === 'string' ? account.trim() : '';
  if (!safeService || /[\0\r\n]/.test(safeService) || safeService.startsWith('-')) {
    throw new Error(`invalid Keychain service name: ${JSON.stringify(service)}`);
  }
  if (!safeAccount || /[\0\r\n]/.test(safeAccount) || safeAccount.startsWith('-')) {
    throw new Error(`invalid Keychain account name: ${JSON.stringify(account)}`);
  }

  const res = spawnSync(
    securityBin,
    ['find-generic-password', '-s', safeService, '-a', safeAccount, '-w'],
    {
      env,
      encoding: 'utf8',
      timeout: 15_000,
      maxBuffer: 1024 * 1024,
    },
  );
  if (res.error) {
    throw new Error(
      `failed to invoke macOS Keychain (${securityBin}) for service '${safeService}' account '${safeAccount}': ${res.error.message}`,
    );
  }
  const rawStdout = (res.stdout ?? '').trim();
  if (res.status !== 0) {
    const safeStderr = redactSecrets((res.stderr ?? '').trim(), [rawStdout]).slice(0, 200);
    throw new Error(
      `macOS Keychain item not found or inaccessible for service '${safeService}' account '${safeAccount}' (exit ${res.status})${safeStderr ? `: ${safeStderr}` : ''}`,
    );
  }
  try {
    return decodeGitHubAppPrivateKeyPem(rawStdout);
  } catch (err) {
    const safeMsg = redactSecrets(err instanceof Error ? err.message : String(err), [rawStdout]);
    throw new Error(
      `invalid private key stored in macOS Keychain service '${safeService}' account '${safeAccount}': ${safeMsg}`,
    );
  }
}

export function resolveGitHubAppPrivateKeyPem({
  privateKeyPath = null,
  keychainService = null,
  keychainAccount = null,
  platform = process.platform,
  env = process.env,
  securityBin = 'security',
}) {
  if (typeof privateKeyPath === 'string' && privateKeyPath.trim()) {
    const resolved = path.resolve(privateKeyPath.trim());
    if (!fs.existsSync(resolved) || !fs.statSync(resolved).isFile()) {
      throw new Error(`GitHub App private key file does not exist or is not a file: ${resolved}`);
    }
    const raw = fs.readFileSync(resolved, 'utf8');
    try {
      return decodeGitHubAppPrivateKeyPem(raw);
    } catch (err) {
      const safeMsg = redactSecrets(err instanceof Error ? err.message : String(err), [raw.trim()]);
      throw new Error(`invalid GitHub App private key file ${resolved}: ${safeMsg}`);
    }
  }
  if (typeof keychainService === 'string' && keychainService.trim()) {
    return readGitHubAppPrivateKeyFromKeychain({
      service: keychainService,
      account: keychainAccount,
      platform,
      env,
      securityBin,
    });
  }
  throw new Error('missing GitHub App private key source (provide privateKeyPath or keychainService)');
}

export function parseGitHubRemoteUrl(remoteUrl, { allowedHosts = ['github.com'] } = {}) {
  const raw = String(remoteUrl ?? '').trim();
  if (!raw) return null;

  let host = null;
  let owner = null;
  let repo = null;

  const scpMatch = /^git@([^:/]+):([^/]+)\/(.+?)(?:\.git)?\/?$/.exec(raw);
  if (scpMatch) {
    host = scpMatch[1].toLowerCase();
    owner = scpMatch[2];
    repo = scpMatch[3];
  } else if (/^(?:https?|ssh):\/\//i.test(raw)) {
    let parsed;
    try {
      parsed = new URL(raw);
    } catch {
      return null;
    }
    host = parsed.hostname.toLowerCase();
    const segments = parsed.pathname.replace(/^\/+|\/+$/g, '').split('/');
    if (segments.length !== 2) return null;
    owner = segments[0];
    repo = segments[1].replace(/\.git$/i, '');
  } else {
    return null;
  }

  const allowed = new Set(allowedHosts.map((h) => String(h).toLowerCase()));
  if (!host || !allowed.has(host)) return null;
  const safeSegment = /^[A-Za-z0-9_.-]+$/;
  if (
    !owner ||
    !repo ||
    owner === '.' ||
    owner === '..' ||
    repo === '.' ||
    repo === '..' ||
    !safeSegment.test(owner) ||
    !safeSegment.test(repo)
  ) {
    return null;
  }

  return {
    host,
    owner,
    repo,
    httpsUrl: `https://${host}/${owner}/${repo}.git`,
  };
}

export function createGitHubAppJwt({
  appId,
  privateKeyPem,
  nowSeconds = Math.floor(Date.now() / 1000),
}) {
  const iss = String(appId ?? '').trim();
  if (!iss) throw new Error('createGitHubAppJwt requires non-empty appId');
  if (typeof privateKeyPem !== 'string' || !privateKeyPem.includes('PRIVATE KEY')) {
    throw new Error('createGitHubAppJwt requires a PEM-encoded RSA private key');
  }
  const now = Math.floor(Number(nowSeconds));
  if (!Number.isFinite(now) || now <= 0) {
    throw new Error(`createGitHubAppJwt invalid nowSeconds: ${nowSeconds}`);
  }
  const header = Buffer.from(JSON.stringify({ alg: 'RS256', typ: 'JWT' }), 'utf8').toString('base64url');
  const payload = Buffer.from(
    JSON.stringify({ iat: now - 60, exp: now + 540, iss }),
    'utf8',
  ).toString('base64url');
  const signingInput = `${header}.${payload}`;
  const signature = crypto
    .createSign('RSA-SHA256')
    .update(signingInput)
    .end()
    .sign(privateKeyPem)
    .toString('base64url');
  return `${signingInput}.${signature}`;
}

export async function mintGitHubAppInstallationToken({
  appId,
  privateKeyPem,
  owner,
  repo,
  installationId = null,
  needsWorkflowsPermission = false,
  apiUrl = DEFAULT_GITHUB_API_URL,
  fetchImpl = globalThis.fetch,
  nowSeconds = Math.floor(Date.now() / 1000),
}) {
  if (typeof fetchImpl !== 'function') {
    throw new Error('mintGitHubAppInstallationToken requires fetch implementation');
  }
  const jwt = createGitHubAppJwt({ appId, privateKeyPem, nowSeconds });
  const baseUrl = String(apiUrl || DEFAULT_GITHUB_API_URL).replace(/\/+$/, '');
  const headers = {
    Accept: 'application/vnd.github+json',
    Authorization: `Bearer ${jwt}`,
    'X-GitHub-Api-Version': '2022-11-28',
    'User-Agent': 'thinksmart-merge-queue',
  };

  let resolvedInstallationId = installationId ? String(installationId).trim() : '';
  if (!resolvedInstallationId) {
    const instUrl = `${baseUrl}/repos/${encodeURIComponent(owner)}/${encodeURIComponent(repo)}/installation`;
    let instRes;
    try {
      instRes = await fetchImpl(instUrl, { method: 'GET', headers });
    } catch (err) {
      throw new Error(
        `GitHub App installation lookup failed for ${owner}/${repo}: ${redactSecrets(err instanceof Error ? err.message : String(err), [jwt])}`,
      );
    }
    const instText = await instRes.text();
    if (!instRes.ok) {
      throw new Error(
        `GitHub App installation lookup failed for ${owner}/${repo} (HTTP ${instRes.status}): ${redactSecrets(instText, [jwt]).slice(0, 300)}`,
      );
    }
    const instDoc = JSON.parse(instText);
    if (!instDoc || (typeof instDoc.id !== 'number' && typeof instDoc.id !== 'string')) {
      throw new Error(`GitHub App installation lookup for ${owner}/${repo} returned no installation id`);
    }
    resolvedInstallationId = String(instDoc.id);
  }

  const tokenUrl = `${baseUrl}/app/installations/${encodeURIComponent(resolvedInstallationId)}/access_tokens`;
  const permissions = needsWorkflowsPermission
    ? { contents: 'write', workflows: 'write' }
    : { contents: 'write' };
  let tokenRes;
  try {
    tokenRes = await fetchImpl(tokenUrl, {
      method: 'POST',
      headers: { ...headers, 'Content-Type': 'application/json' },
      body: JSON.stringify({
        repositories: [repo],
        permissions,
      }),
    });
  } catch (err) {
    throw new Error(
      `GitHub App access token mint failed for ${owner}/${repo} installation ${resolvedInstallationId}: ${redactSecrets(err instanceof Error ? err.message : String(err), [jwt])}`,
    );
  }
  const tokenText = await tokenRes.text();
  if (!tokenRes.ok) {
    throw new Error(
      `GitHub App access token mint failed for ${owner}/${repo} installation ${resolvedInstallationId} (HTTP ${tokenRes.status}): ${redactSecrets(tokenText, [jwt]).slice(0, 300)}`,
    );
  }
  const tokenDoc = JSON.parse(tokenText);
  if (typeof tokenDoc?.token !== 'string' || !tokenDoc.token.trim()) {
    throw new Error(`GitHub App access token response missing token for ${owner}/${repo}`);
  }
  return {
    token: tokenDoc.token.trim(),
    expires_at: typeof tokenDoc.expires_at === 'string' ? tokenDoc.expires_at : null,
    installation_id: resolvedInstallationId,
  };
}

export function mintGitHubAppInstallationTokenSync(params, { env = process.env } = {}) {
  const payload = { ...params };
  if ((!payload.owner || !payload.repo) && payload.remoteUrl) {
    const parsedRemote = parseGitHubRemoteUrl(payload.remoteUrl);
    if (!parsedRemote) {
      throw new Error(`mintGitHubAppInstallationTokenSync invalid remoteUrl: ${JSON.stringify(payload.remoteUrl)}`);
    }
    payload.owner = parsedRemote.owner;
    payload.repo = parsedRemote.repo;
  }
  const result = spawnSync(process.execPath, [GIT_MODULE_PATH, '--mint-github-app-token'], {
    input: JSON.stringify(payload),
    env,
    encoding: 'utf8',
    timeout: 30_000,
    maxBuffer: 1024 * 1024,
  });
  if (result.error) throw result.error;
  if (result.status !== 0) {
    const detail = (result.stderr || result.stdout || '').trim();
    throw new Error(`GitHub App token mint subprocess failed (exit ${result.status}): ${detail}`);
  }
  const parsed = JSON.parse((result.stdout || '').trim());
  if (typeof parsed?.token !== 'string' || !parsed.token.trim()) {
    throw new Error('GitHub App token mint subprocess returned empty token');
  }
  return parsed;
}

export function withGitAskPass(token, fn) {
  if (typeof token !== 'string' || !token || /[\0\r\n]/.test(token)) {
    throw new Error('withGitAskPass requires a single-line non-empty token');
  }
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'alan-mq-askpass-'));
  fs.chmodSync(dir, 0o700);
  const tokenFile = path.join(dir, 'token');
  const askpassFile = path.join(dir, 'askpass.sh');
  const askpassScript = [
    '#!/bin/sh',
    'case "$1" in',
    "  [Uu]sername*|*[Uu]sername*) printf '%s\\n' 'x-access-token' ;;",
    '  [Pp]assword*|*[Pp]assword*) cat "$MERGE_QUEUE_GIT_TOKEN_FILE" ;;',
    '  *) exit 1 ;;',
    'esac',
    '',
  ].join('\n');

  try {
    fs.writeFileSync(tokenFile, `${token}\n`, { mode: 0o600 });
    fs.chmodSync(tokenFile, 0o600);
    fs.writeFileSync(askpassFile, askpassScript, { mode: 0o700 });
    fs.chmodSync(askpassFile, 0o700);
    return fn({
      dir,
      askpassPath: askpassFile,
      tokenFilePath: tokenFile,
      env: {
        GIT_ASKPASS: askpassFile,
        GIT_TERMINAL_PROMPT: '0',
        GCM_INTERACTIVE: 'never',
        MERGE_QUEUE_GIT_TOKEN_FILE: tokenFile,
      },
    });
  } finally {
    try {
      if (fs.existsSync(tokenFile)) fs.writeFileSync(tokenFile, '', { mode: 0o600 });
    } catch {
      // Best-effort token overwrite before removal.
    }
    fs.rmSync(dir, { recursive: true, force: true });
  }
}

export function pushLinearFastForwardWithAuth({
  worktreeDir,
  remote,
  mainBranch,
  baseSha = null,
  candidateSha,
  env = process.env,
  mintTokenSync = mintGitHubAppInstallationTokenSync,
}) {
  const remoteUrlRes = runGit(worktreeDir, ['remote', 'get-url', '--push', remote], {
    allowFail: true,
    env,
  });
  const remoteUrl = remoteUrlRes.ok
    ? remoteUrlRes.stdout.trim()
    : runGit(worktreeDir, ['remote', 'get-url', remote], { allowFail: true, env }).stdout.trim();
  const ghRemote = parseGitHubRemoteUrl(remoteUrl);
  const appConfig = ghRemote ? loadMergeQueueAppConfig(env) : null;

  if (!appConfig) {
    // Strictly fast-forward push: NEVER --force, NEVER --force-with-lease, NEVER '+' refspec.
    const res = runGit(worktreeDir, ['push', remote, `${candidateSha}:refs/heads/${mainBranch}`], {
      allowFail: true,
      env,
    });
    if (res.ok) return { ok: true, authMode: 'default' };
    const combined = `${res.stderr}\n${res.stdout}`;
    const nonFastForward = /non-fast-forward|fetch first|\[rejected\]/i.test(combined);
    return { ok: false, nonFastForward, stderr: combined.trim(), authMode: 'default' };
  }

  let needsWorkflowsPermission = false;
  if (baseSha) {
    const diffRes = runGit(worktreeDir, ['diff', '-z', '--name-only', `${baseSha}..${candidateSha}`], {
      allowFail: true,
      env,
    });
    if (diffRes.ok) {
      needsWorkflowsPermission = diffRes.stdout
        .split('\0')
        .filter(Boolean)
        .some((file) => normalizeRepoPath(file).startsWith('.github/workflows/'));
    }
  }

  const mintReq = {
    appId: appConfig.appId,
    privateKeyPath: appConfig.privateKeyPath,
    keychainService: appConfig.keychainService,
    keychainAccount: appConfig.keychainAccount,
    owner: ghRemote.owner,
    repo: ghRemote.repo,
    installationId: appConfig.installationId,
    needsWorkflowsPermission,
    apiUrl: appConfig.apiUrl,
  };
  const minted =
    mintTokenSync === mintGitHubAppInstallationTokenSync
      ? mintGitHubAppInstallationTokenSync(mintReq, { env })
      : mintTokenSync(mintReq);

  // Never put the token in `.git/config`, argv, or logs; clear credential helpers for this
  // single push so cached personal credentials cannot override the Merge Queue App token.
  let res;
  try {
    res = withGitAskPass(minted.token, ({ env: askPassEnv }) =>
      runGit(
        worktreeDir,
        [
          '-c',
          'credential.helper=',
          '-c',
          'http.extraheader=',
          '-c',
          `http.https://${ghRemote.host}/.extraheader=`,
          'push',
          ghRemote.httpsUrl,
          `${candidateSha}:refs/heads/${mainBranch}`,
        ],
        {
          allowFail: true,
          env: { ...env, ...askPassEnv },
        },
      ),
    );
  } catch (err) {
    throw new Error(redactSecrets(err instanceof Error ? err.message : String(err), [minted.token]));
  }

  if (res.ok) {
    runGit(worktreeDir, ['update-ref', `refs/remotes/${remote}/${mainBranch}`, candidateSha], {
      allowFail: true,
      env,
    });
    return { ok: true, authMode: 'github-app' };
  }

  const combined = redactSecrets(`${res.stderr}\n${res.stdout}`, [minted.token]);
  const nonFastForward = /non-fast-forward|fetch first|\[rejected\]/i.test(combined);
  return { ok: false, nonFastForward, stderr: combined.trim(), authMode: 'github-app' };
}

if (
  process.argv[1] &&
  pathToFileURL(path.resolve(process.argv[1])).href === import.meta.url &&
  process.argv[2] === '--mint-github-app-token'
) {
  (async () => {
    const raw = fs.readFileSync(0, 'utf8');
    const req = JSON.parse(raw);
    const privateKeyPem = resolveGitHubAppPrivateKeyPem({
      privateKeyPath: req.privateKeyPath ?? null,
      keychainService: req.keychainService ?? null,
      keychainAccount: req.keychainAccount || req.appId || null,
      platform: req.platform ?? process.platform,
    });
    const minted = await mintGitHubAppInstallationToken({
      appId: req.appId,
      privateKeyPem,
      owner: req.owner,
      repo: req.repo,
      installationId: req.installationId ?? null,
      needsWorkflowsPermission: Boolean(req.needsWorkflowsPermission),
      apiUrl: req.apiUrl ?? DEFAULT_GITHUB_API_URL,
    });
    process.stdout.write(JSON.stringify(minted) + '\n');
  })().catch((err) => {
    process.stderr.write(`${err instanceof Error ? err.message : String(err)}\n`);
    process.exitCode = 1;
  });
}
