#!/usr/bin/env node
// Diff-scoped mutation testing gate (`cargo mutants --in-diff`) for Layer B.
// Restricts mutation scope to changed production Rust files, reuses warm
// CARGO_TARGET_DIR, fails closed on missed mutants or unviable/timeout policy
// violations, and emits a machine-readable JSON receipt.

import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { parseArgs } from 'node:util';

const GIT_ENV_OVERRIDES = [
  'GIT_DIR',
  'GIT_WORK_TREE',
  'GIT_INDEX_FILE',
  'GIT_COMMON_DIR',
  'GIT_OBJECT_DIRECTORY',
  'GIT_ALTERNATE_OBJECT_DIRECTORIES',
  'GIT_PREFIX',
];

const EXIT_CODE_MEANINGS = {
  0: 'ok',
  1: 'usage_error',
  2: 'missed_mutants',
  3: 'timeout',
  4: 'baseline_failed',
  5: 'diff_mismatch',
  6: 'invalid_diff',
  70: 'internal_error',
};

function cleanGitEnv(baseEnv = process.env) {
  const env = { ...baseEnv };
  for (const key of GIT_ENV_OVERRIDES) delete env[key];
  return env;
}

function runGit(repoRoot, args, { optional = false } = {}) {
  const result = spawnSync('git', args, {
    cwd: repoRoot,
    env: cleanGitEnv(),
    encoding: 'utf8',
    maxBuffer: 64 * 1024 ** 2,
  });
  if (result.error) throw result.error;
  if (result.status === 0) return result.stdout;
  if (optional) return null;
  const detail = (result.stderr || result.stdout || '').trim();
  throw new Error(`git ${args.join(' ')} failed (exit ${result.status}): ${detail}`);
}

function parseTomlStringArray(sectionText, key) {
  const re = new RegExp(`^[ \\t]*${key}\\s*=\\s*\\[([\\s\\S]*?)\\]`, 'm');
  const match = re.exec(sectionText);
  if (!match) return [];
  const body = match[1].replace(/#[^\n]*/g, '');
  const items = [];
  for (const m of body.matchAll(/"([^"]+)"|'([^']+)'/g)) {
    const raw = (m[1] ?? m[2] ?? '').replaceAll('\\', '/').replace(/^(?:\.\/)+/, '').replace(/\/+$/, '');
    if (raw) items.push(raw);
  }
  return items;
}

export function parseWorkspaceMembersFromToml(tomlText) {
  const lines = String(tomlText ?? '').split(/\r?\n/);
  const sectionLines = [];
  let inWorkspace = false;
  for (const line of lines) {
    const trimmed = line.trim();
    if (/^\[{1,2}[A-Za-z0-9_."' -]+\]{1,2}(?:\s*#.*)?$/.test(trimmed)) {
      if (inWorkspace) break;
      if (/^\[workspace\](?:\s*#.*)?$/.test(trimmed)) {
        inWorkspace = true;
      }
      continue;
    }
    if (inWorkspace) sectionLines.push(line);
  }
  const section = sectionLines.join('\n');
  return {
    members: parseTomlStringArray(section, 'members'),
    exclude: parseTomlStringArray(section, 'exclude'),
  };
}

function expandWorkspaceMemberPattern(repoRoot, pattern, excludeSet) {
  if (!pattern.includes('*')) return excludeSet.has(pattern) ? [] : [pattern];
  // Support common trailing `/*` Cargo workspace globs without external deps.
  if (pattern.endsWith('/*') && !pattern.slice(0, -2).includes('*')) {
    const parent = pattern.slice(0, -2);
    const parentAbs = path.join(repoRoot, parent);
    if (!fs.existsSync(parentAbs) || !fs.statSync(parentAbs).isDirectory()) return [];
    const results = [];
    for (const entry of fs.readdirSync(parentAbs, { withFileTypes: true })) {
      if (!entry.isDirectory()) continue;
      const rel = `${parent}/${entry.name}`;
      if (excludeSet.has(rel)) continue;
      if (fs.existsSync(path.join(repoRoot, rel, 'Cargo.toml'))) results.push(rel);
    }
    return results;
  }
  return [];
}

function findStandaloneAppCrates(repoRoot, workspaceSet) {
  const appsDir = path.join(repoRoot, 'apps');
  if (!fs.existsSync(appsDir) || !fs.statSync(appsDir).isDirectory()) return [];
  const crates = [];
  function walk(relDir) {
    const abs = path.join(repoRoot, relDir);
    if (fs.existsSync(path.join(abs, 'Cargo.toml')) && !workspaceSet.has(relDir)) {
      crates.push(relDir);
      return;
    }
    for (const entry of fs.readdirSync(abs, { withFileTypes: true })) {
      if (!entry.isDirectory()) continue;
      if (['target', 'node_modules', '.git', 'src', 'tests'].includes(entry.name)) continue;
      walk(`${relDir}/${entry.name}`);
    }
  }
  for (const entry of fs.readdirSync(appsDir, { withFileTypes: true })) {
    if (entry.isDirectory()) walk(`apps/${entry.name}`);
  }
  return crates.sort();
}

export function discoverCrateRoots(repoRoot) {
  const rootCargo = path.join(repoRoot, 'Cargo.toml');
  const workspaceMembers = new Set();
  if (fs.existsSync(rootCargo)) {
    const { members, exclude } = parseWorkspaceMembersFromToml(fs.readFileSync(rootCargo, 'utf8'));
    const excludeSet = new Set(exclude);
    for (const member of members) {
      for (const expanded of expandWorkspaceMemberPattern(repoRoot, member, excludeSet)) {
        workspaceMembers.add(expanded);
      }
    }
  }
  const standaloneApps = findStandaloneAppCrates(repoRoot, workspaceMembers);
  const all = [...new Set([...workspaceMembers, ...standaloneApps])].sort();
  return {
    workspace_members: [...workspaceMembers].sort(),
    standalone_apps: standaloneApps,
    all_crate_roots: all,
  };
}

export function isProductionRustPath(rawPath, crateRoots = null) {
  const normalized = String(rawPath).replaceAll('\\', '/').replace(/^(?:\.\/)+/, '');
  if (!normalized.endsWith('.rs')) return false;
  if (/(?:^|\/)tests\//.test(normalized)) return false;
  if (/(?:^|\/)tests\.rs$/.test(normalized)) return false;
  if (/_tests?\.rs$/.test(normalized)) return false;

  if (Array.isArray(crateRoots) && crateRoots.length > 0) {
    return crateRoots.some((root) => {
      const cleanRoot = String(root).replaceAll('\\', '/').replace(/^(?:\.\/)+/, '').replace(/\/+$/, '');
      return cleanRoot.length > 0 && normalized.startsWith(`${cleanRoot}/src/`);
    });
  }

  return /^(?:crates|apps)\/(?:[^/]+\/)+src\/.+\.rs$/.test(normalized);
}

export function verifyCheckoutMatchesHead(repoRoot, expectedHeadSha) {
  const checkedOutHead = runGit(
    repoRoot,
    ['rev-parse', '--verify', '--end-of-options', 'HEAD^{commit}'],
    { optional: true },
  )?.trim();
  if (!checkedOutHead) {
    return {
      ok: false,
      status: 'failed_checkout_mismatch',
      checked_out_head: null,
      dirty_entries: [],
      reason: 'could not resolve checked-out HEAD commit in repository',
    };
  }
  if (checkedOutHead !== expectedHeadSha) {
    return {
      ok: false,
      status: 'failed_checkout_mismatch',
      checked_out_head: checkedOutHead,
      dirty_entries: [],
      reason: `checked-out HEAD (${checkedOutHead}) does not match requested --head (${expectedHeadSha}); check out the target commit before running mutation tests`,
    };
  }

  const statusOut = runGit(repoRoot, [
    'status',
    '--porcelain=v1',
    '--untracked-files=normal',
  ]);
  const dirtyEntries = statusOut
    .split('\n')
    .map((line) => line.trimEnd())
    .filter(Boolean);
  if (dirtyEntries.length > 0) {
    const preview = dirtyEntries.slice(0, 10).join(', ');
    const suffix = dirtyEntries.length > 10 ? ` (+${dirtyEntries.length - 10} more)` : '';
    return {
      ok: false,
      status: 'failed_dirty_checkout',
      checked_out_head: checkedOutHead,
      dirty_entries: dirtyEntries.slice(0, 50),
      reason: `working tree has ${dirtyEntries.length} uncommitted or untracked change(s) (${preview}${suffix}); mutation testing requires a clean checkout matching ${expectedHeadSha}`,
    };
  }

  return {
    ok: true,
    status: 'clean',
    checked_out_head: checkedOutHead,
    dirty_entries: [],
    reason: null,
  };
}

export function resolveBaseAndHead(repoRoot, { base = null, head = 'HEAD' } = {}) {
  const headSha = runGit(
    repoRoot,
    ['rev-parse', '--verify', '--end-of-options', `${head}^{commit}`],
    { optional: true },
  )?.trim();
  if (!headSha) {
    throw new Error(`head ref "${head}" does not resolve to a commit`);
  }

  const baseCandidates = base == null ? ['origin/main', 'main'] : [base];
  let resolvedBaseRef = null;
  let baseSha = null;
  for (const ref of baseCandidates) {
    const sha = runGit(
      repoRoot,
      ['rev-parse', '--verify', '--end-of-options', `${ref}^{commit}`],
      { optional: true },
    )?.trim();
    if (sha) {
      resolvedBaseRef = ref;
      baseSha = sha;
      break;
    }
  }
  if (!baseSha) {
    throw new Error(
      base != null
        ? `base ref "${base}" does not resolve to a commit`
        : 'could not resolve default base ref (origin/main or main); pass --base <ref>',
    );
  }

  const mergeBase = runGit(repoRoot, ['merge-base', baseSha, headSha], { optional: true })?.trim();
  if (!mergeBase) {
    throw new Error(`could not determine merge-base between "${resolvedBaseRef}" and "${head}"`);
  }

  return {
    base_ref: resolvedBaseRef,
    base_sha: baseSha,
    head_ref: head,
    head_sha: headSha,
    merge_base: mergeBase,
  };
}

export function listChangedProductionRustFiles(repoRoot, mergeBase, headSha) {
  const raw = runGit(repoRoot, ['diff', '-z', '--name-only', '--no-renames', mergeBase, headSha]);
  const allChanged = raw.split('\0').filter(Boolean);
  const { all_crate_roots } = discoverCrateRoots(repoRoot);
  const crateRoots = all_crate_roots.length > 0 ? all_crate_roots : null;
  const prod = [...new Set(allChanged.filter((file) => isProductionRustPath(file, crateRoots)))].sort();
  return { all_changed_count: allChanged.length, production_rust_files: prod };
}

export function groupFilesByManifest(repoRoot, prodFiles) {
  const { standalone_apps } = discoverCrateRoots(repoRoot);
  const sortedStandalone = [...standalone_apps].sort((a, b) => b.length - a.length);
  const groups = new Map();
  for (const file of prodFiles) {
    const normalized = String(file).replaceAll('\\', '/').replace(/^(?:\.\/)+/, '');
    let manifestDir = '.';
    const matchedApp = sortedStandalone.find((appDir) => normalized.startsWith(`${appDir}/`));
    if (matchedApp) {
      manifestDir = matchedApp;
    } else {
      const appMatch = /^(apps\/[^/]+)\//.exec(normalized);
      if (appMatch && fs.existsSync(path.join(repoRoot, appMatch[1], 'Cargo.toml'))) {
        manifestDir = appMatch[1];
      }
    }
    if (!groups.has(manifestDir)) groups.set(manifestDir, []);
    groups.get(manifestDir).push(normalized);
  }
  return [...groups.entries()]
    .sort(([a], [b]) => a.localeCompare(b))
    .map(([manifestDir, files]) => ({
      manifest_dir: manifestDir,
      manifest_path: manifestDir === '.' ? 'Cargo.toml' : `${manifestDir}/Cargo.toml`,
      files: files.sort(),
    }));
}

function buildFilteredDiff(repoRoot, mergeBase, headSha, manifestDir, files) {
  const args = ['diff', '--no-renames', '--unified=3'];
  if (manifestDir !== '.') args.push(`--relative=${manifestDir}`);
  args.push(mergeBase, headSha, '--', ...files);
  return runGit(repoRoot, args);
}

function readOptionalNonNegativeInt(value) {
  return typeof value === 'number' && Number.isInteger(value) && value >= 0 ? value : null;
}

function hasBaselineFailure(doc) {
  const entries = Array.isArray(doc?.outcomes) ? doc.outcomes : [];
  for (const item of entries) {
    if (!item || typeof item !== 'object') continue;
    if (item.scenario === 'Baseline' || item.scenario?.Baseline !== undefined) {
      const status = String(item.summary ?? item.status ?? '').toLowerCase();
      if (status && !['success', 'ok', 'passed'].includes(status)) {
        return `baseline failed (${item.summary ?? item.status})`;
      }
    }
  }
  return null;
}

export function parseOutcomesDocument(doc) {
  if (!doc || typeof doc !== 'object') {
    return { valid: false, error: 'outcomes document must be a JSON object' };
  }

  const baselineErr = hasBaselineFailure(doc);
  if (baselineErr) {
    return { valid: false, baselineFailed: true, error: baselineErr };
  }

  const summaryObj = doc.summary && typeof doc.summary === 'object' ? doc.summary : doc;
  const caught = readOptionalNonNegativeInt(summaryObj.caught);
  const missed = readOptionalNonNegativeInt(summaryObj.missed);
  const timeout = readOptionalNonNegativeInt(summaryObj.timeout);
  const unviable = readOptionalNonNegativeInt(summaryObj.unviable);

  if (caught !== null && missed !== null && timeout !== null && unviable !== null) {
    const explicitTotal =
      readOptionalNonNegativeInt(summaryObj.total_mutants) ??
      readOptionalNonNegativeInt(summaryObj.total);
    const summed = caught + missed + timeout + unviable;
    if (explicitTotal !== null && explicitTotal < summed) {
      return {
        valid: false,
        error: `inconsistent outcomes totals: total=${explicitTotal} < sum=${summed}`,
      };
    }
    const total = explicitTotal ?? summed;
    const errors = Array.isArray(doc.errors) ? doc.errors : [];
    const missedDetails = extractMissedDetails(doc);
    return {
      valid: true,
      counts: { total, caught, missed, timeout, unviable },
      errors,
      missed_details: missedDetails,
    };
  }

  const entries = Array.isArray(doc.outcomes)
    ? doc.outcomes
    : Array.isArray(doc.mutants)
      ? doc.mutants
      : null;
  if (!entries) {
    return {
      valid: false,
      error: 'outcomes.json missing numeric summary fields and outcomes/mutants array',
    };
  }

  const counts = { total: 0, caught: 0, missed: 0, timeout: 0, unviable: 0 };
  const missedDetails = [];
  for (const item of entries) {
    if (!item || typeof item !== 'object') continue;
    const scenario = item.scenario;
    if (scenario === 'Baseline' || scenario?.Baseline !== undefined) continue;
    const rawStatus = String(item.summary ?? item.status ?? '').toLowerCase();
    if (rawStatus === 'caught' || rawStatus === 'caughtmutant') {
      counts.caught += 1;
      counts.total += 1;
    } else if (rawStatus === 'missed' || rawStatus === 'missedmutant') {
      counts.missed += 1;
      counts.total += 1;
      missedDetails.push(formatMissedDetail(item));
    } else if (rawStatus === 'timeout') {
      counts.timeout += 1;
      counts.total += 1;
    } else if (rawStatus === 'unviable') {
      counts.unviable += 1;
      counts.total += 1;
    } else {
      return { valid: false, error: `unrecognized mutant outcome status "${item.summary ?? item.status}"` };
    }
  }
  return {
    valid: true,
    counts,
    errors: Array.isArray(doc.errors) ? doc.errors : [],
    missed_details: missedDetails,
  };
}

function formatMissedDetail(item) {
  const mutant = item.scenario?.Mutant ?? item;
  const file = mutant.file ?? item.file ?? 'unknown';
  const line = mutant.span?.start?.line ?? mutant.line ?? item.line ?? null;
  const fnName = mutant.function?.function_name ?? mutant.function ?? item.function ?? null;
  const replacement = mutant.replacement ?? item.replacement ?? null;
  return { file, line, function: fnName, replacement };
}

function extractMissedDetails(doc) {
  const entries = Array.isArray(doc.outcomes)
    ? doc.outcomes
    : Array.isArray(doc.mutants)
      ? doc.mutants
      : [];
  const details = [];
  for (const item of entries) {
    const rawStatus = String(item?.summary ?? item?.status ?? '').toLowerCase();
    if (rawStatus === 'missed' || rawStatus === 'missedmutant') {
      details.push(formatMissedDetail(item));
    }
  }
  return details;
}

function locateOutcomesFile(outDir) {
  const candidates = [
    path.join(outDir, 'mutants.out', 'outcomes.json'),
    path.join(outDir, 'outcomes.json'),
  ];
  for (const candidate of candidates) {
    if (fs.existsSync(candidate)) return candidate;
  }
  return null;
}

function invokeMutantsRunner({
  runner,
  cwd,
  patchPath,
  outDir,
  targetDir,
  timeoutSecs,
  extraArgs = [],
}) {
  const env = { ...process.env };
  if (targetDir) env.CARGO_TARGET_DIR = path.resolve(targetDir);

  let cmd;
  let args;
  if (runner) {
    const resolvedRunner = path.resolve(runner);
    if (resolvedRunner.endsWith('.mjs') || resolvedRunner.endsWith('.js')) {
      cmd = process.execPath;
      args = [resolvedRunner, '--in-diff', patchPath, '-o', outDir, ...extraArgs];
    } else {
      cmd = runner;
      args = ['--in-diff', patchPath, '-o', outDir, ...extraArgs];
    }
  } else {
    cmd = 'cargo';
    args = ['mutants', '--in-diff', patchPath, '-o', outDir];
    if (timeoutSecs != null) args.push('--timeout', String(timeoutSecs));
    args.push(...extraArgs);
  }

  const startedAt = Date.now();
  const result = spawnSync(cmd, args, {
    cwd,
    env,
    encoding: 'utf8',
    maxBuffer: 64 * 1024 ** 2,
  });
  const durationMs = Date.now() - startedAt;

  return {
    cmd,
    args,
    cwd,
    exit_code: result.status,
    signal: result.signal ?? null,
    spawn_error: result.error ? result.error.message : null,
    duration_ms: durationMs,
    stdout: result.stdout ?? '',
    stderr: result.stderr ?? '',
    cargo_target_dir: env.CARGO_TARGET_DIR ?? null,
  };
}

export function evaluateMutantOutcomes({
  exitCode,
  spawnError,
  parsed,
  policy = {},
}) {
  const maxTimeouts = policy.maxTimeouts ?? 0;
  const maxUnviable = policy.maxUnviable ?? null;
  const allowAllUnviable = policy.allowAllUnviable ?? false;
  const minMutants = policy.minMutants ?? 0;

  const reasons = [];

  if (spawnError) {
    return {
      passed: false,
      status: 'failed_runner_error',
      reasons: [`runner spawn error: ${spawnError}`],
    };
  }

  if (!parsed || !parsed.valid) {
    const exitMeaning = EXIT_CODE_MEANINGS[exitCode] ?? `exit_${exitCode}`;
    const errMsg = parsed?.error ?? 'missing outcomes.json from mutation runner';
    if (parsed?.baselineFailed || exitCode === 4) {
      return {
        passed: false,
        status: 'failed_baseline',
        reasons: [`baseline tests failed (exit ${exitCode}): ${errMsg}`],
      };
    }
    if (exitCode !== 0 && exitCode !== 2 && exitCode !== 3) {
      const statusMap = {
        5: 'failed_diff_mismatch',
        6: 'failed_invalid_diff',
      };
      return {
        passed: false,
        status: statusMap[exitCode] ?? 'failed_runner_error',
        reasons: [`runner exited with code ${exitCode} (${exitMeaning}); ${errMsg}`],
      };
    }
    return {
      passed: false,
      status: 'failed_zero_work',
      reasons: [`zero-work guard: ${errMsg} (exit ${exitCode})`],
    };
  }

  const { counts, errors } = parsed;

  if (errors.length > 0) {
    return {
      passed: false,
      status: 'failed_zero_work',
      reasons: [`mutant generation reported errors: ${errors.join('; ')}`],
    };
  }

  if (counts.missed > 0) {
    reasons.push(`missed mutants (${counts.missed}) exceed 0`);
  }
  if (counts.timeout > maxTimeouts) {
    reasons.push(`timeout mutants (${counts.timeout}) exceed max (${maxTimeouts})`);
  }
  if (maxUnviable !== null && counts.unviable > maxUnviable) {
    reasons.push(`unviable mutants (${counts.unviable}) exceed max (${maxUnviable})`);
  }
  if (
    !allowAllUnviable &&
    counts.total > 0 &&
    counts.caught === 0 &&
    counts.missed === 0 &&
    counts.timeout === 0 &&
    counts.unviable === counts.total
  ) {
    reasons.push(
      `all ${counts.total} generated mutant(s) were unviable; zero viable mutants tested`,
    );
  }
  if (counts.total < minMutants) {
    reasons.push(`generated mutants (${counts.total}) below min-mutants (${minMutants})`);
  }

  if (reasons.length > 0) {
    let status = 'failed_policy';
    if (counts.missed > 0) status = 'failed_missed_mutants';
    else if (counts.timeout > maxTimeouts) status = 'failed_timeout_policy';
    else if (
      (maxUnviable !== null && counts.unviable > maxUnviable) ||
      (!allowAllUnviable && counts.total > 0 && counts.unviable === counts.total)
    ) {
      status = 'failed_unviable_policy';
    } else if (counts.total < minMutants) {
      status = 'failed_zero_work';
    }
    return { passed: false, status, reasons };
  }

  const allowedTimeoutExit =
    exitCode === 3 && counts.timeout > 0 && counts.timeout <= maxTimeouts;
  if (exitCode !== 0 && !allowedTimeoutExit) {
    const exitMeaning = EXIT_CODE_MEANINGS[exitCode] ?? `exit_${exitCode}`;
    const statusMap = {
      2: 'failed_missed_mutants',
      3: 'failed_timeout_policy',
      4: 'failed_baseline',
      5: 'failed_diff_mismatch',
      6: 'failed_invalid_diff',
    };
    return {
      passed: false,
      status: statusMap[exitCode] ?? 'failed_runner_error',
      reasons: [`runner exited with non-zero code ${exitCode} (${exitMeaning})`],
    };
  }

  return {
    passed: true,
    status: counts.total === 0 ? 'passed_no_mutants' : 'passed',
    reasons: [],
  };
}

export function runDiffMutants(options = {}) {
  const repoRoot = path.resolve(options.repo ?? process.cwd());
  const refs = resolveBaseAndHead(repoRoot, {
    base: options.base ?? null,
    head: options.head ?? 'HEAD',
  });
  const policy = {
    maxTimeouts: options.maxTimeouts ?? 0,
    maxUnviable: options.maxUnviable ?? null,
    allowAllUnviable: options.allowAllUnviable ?? false,
    minMutants: options.minMutants ?? 0,
  };

  const checkout = verifyCheckoutMatchesHead(repoRoot, refs.head_sha);
  if (!checkout.ok) {
    const receipt = {
      schema_version: 1,
      gate: 'diff-mutants',
      status: checkout.status,
      passed: false,
      ...refs,
      checked_out_head: checkout.checked_out_head,
      dirty_entries: checkout.dirty_entries,
      all_changed_files_count: 0,
      production_rust_files: [],
      manifest_runs: [],
      mutants: { total: 0, caught: 0, missed: 0, timeout: 0, unviable: 0 },
      missed_details: [],
      reasons: [checkout.reason],
      policy,
    };
    writeReceipt(options.receiptOut, receipt);
    return receipt;
  }

  const { all_changed_count, production_rust_files } = listChangedProductionRustFiles(
    repoRoot,
    refs.merge_base,
    refs.head_sha,
  );

  if (production_rust_files.length === 0) {
    const receipt = {
      schema_version: 1,
      gate: 'diff-mutants',
      status: 'skipped_no_rust_diff',
      passed: true,
      ...refs,
      all_changed_files_count: all_changed_count,
      production_rust_files: [],
      manifest_runs: [],
      mutants: { total: 0, caught: 0, missed: 0, timeout: 0, unviable: 0 },
      missed_details: [],
      reasons: [],
      policy,
    };
    writeReceipt(options.receiptOut, receipt);
    return receipt;
  }

  const groups = groupFilesByManifest(repoRoot, production_rust_files);
  const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'alan-diff-mutants-'));

  const aggregated = { total: 0, caught: 0, missed: 0, timeout: 0, unviable: 0 };
  const allMissedDetails = [];
  const allReasons = [];
  const manifestRuns = [];
  let overallPassed = true;
  let overallStatus = 'passed';

  try {
    for (let i = 0; i < groups.length; i++) {
      const group = groups[i];
      const workDir = group.manifest_dir === '.' ? repoRoot : path.join(repoRoot, group.manifest_dir);
      const patch = buildFilteredDiff(
        repoRoot,
        refs.merge_base,
        refs.head_sha,
        group.manifest_dir,
        group.files,
      );

      if (!patch.trim()) {
        manifestRuns.push({
          manifest_path: group.manifest_path,
          files: group.files,
          status: 'skipped_empty_patch',
          passed: true,
          exit_code: 0,
          duration_ms: 0,
          counts: { total: 0, caught: 0, missed: 0, timeout: 0, unviable: 0 },
          reasons: [],
        });
        continue;
      }

      const runDir = path.join(tmpRoot, `group-${i}`);
      const outDir = path.join(runDir, 'out');
      fs.mkdirSync(outDir, { recursive: true });
      const patchPath = path.join(runDir, 'diff.patch');
      fs.writeFileSync(patchPath, patch, 'utf8');

      const execResult = invokeMutantsRunner({
        runner: options.runner ?? null,
        cwd: workDir,
        patchPath,
        outDir,
        targetDir: options.targetDir ?? null,
        timeoutSecs: options.timeoutSecs ?? null,
        extraArgs: options.extraArgs ?? [],
      });

      const outcomesPath = locateOutcomesFile(outDir);
      let parsed = null;
      if (outcomesPath) {
        try {
          const rawJson = JSON.parse(fs.readFileSync(outcomesPath, 'utf8'));
          parsed = parseOutcomesDocument(rawJson);
        } catch (err) {
          parsed = { valid: false, error: `invalid JSON in outcomes.json: ${err.message}` };
        }
      }

      const verdict = evaluateMutantOutcomes({
        exitCode: execResult.exit_code,
        spawnError: execResult.spawn_error,
        parsed,
        policy: { ...policy, minMutants: 0 },
      });

      const counts = parsed?.valid
        ? parsed.counts
        : { total: 0, caught: 0, missed: 0, timeout: 0, unviable: 0 };
      for (const k of ['total', 'caught', 'missed', 'timeout', 'unviable']) {
        aggregated[k] += counts[k];
      }
      if (parsed?.valid && parsed.missed_details.length > 0) {
        allMissedDetails.push(...parsed.missed_details);
      }

      const stderrExcerpt = execResult.stderr.trim().slice(0, 500);
      manifestRuns.push({
        manifest_path: group.manifest_path,
        files: group.files,
        status: verdict.status,
        passed: verdict.passed,
        exit_code: execResult.exit_code,
        duration_ms: execResult.duration_ms,
        cargo_target_dir: execResult.cargo_target_dir,
        counts,
        reasons: verdict.reasons,
        ...(verdict.passed || !stderrExcerpt ? {} : { stderr_excerpt: stderrExcerpt }),
      });

      if (!verdict.passed) {
        overallPassed = false;
        if (overallStatus === 'passed') overallStatus = verdict.status;
        for (const r of verdict.reasons) allReasons.push(`${group.manifest_path}: ${r}`);
      }
    }
  } finally {
    fs.rmSync(tmpRoot, { recursive: true, force: true });
  }

  const aggregateReasons = [];
  let aggregateStatus = null;
  if (aggregated.missed > 0) {
    aggregateStatus ??= 'failed_missed_mutants';
    aggregateReasons.push(`combined: missed mutants (${aggregated.missed}) exceed 0`);
  }
  if (aggregated.timeout > policy.maxTimeouts) {
    aggregateStatus ??= 'failed_timeout_policy';
    aggregateReasons.push(
      `combined: timeout mutants (${aggregated.timeout}) exceed max (${policy.maxTimeouts})`,
    );
  }
  if (policy.maxUnviable !== null && aggregated.unviable > policy.maxUnviable) {
    aggregateStatus ??= 'failed_unviable_policy';
    aggregateReasons.push(
      `combined: unviable mutants (${aggregated.unviable}) exceed max (${policy.maxUnviable})`,
    );
  }
  if (
    !policy.allowAllUnviable &&
    aggregated.total > 0 &&
    aggregated.caught === 0 &&
    aggregated.missed === 0 &&
    aggregated.timeout === 0 &&
    aggregated.unviable === aggregated.total
  ) {
    aggregateStatus ??= 'failed_unviable_policy';
    aggregateReasons.push(
      `combined: all ${aggregated.total} generated mutant(s) were unviable; zero viable mutants tested`,
    );
  }
  if (overallPassed && aggregated.total < policy.minMutants) {
    aggregateStatus ??= 'failed_zero_work';
    aggregateReasons.push(
      `combined: generated mutants (${aggregated.total}) below min-mutants (${policy.minMutants})`,
    );
  }

  if (aggregateReasons.length > 0) {
    if (overallPassed) {
      overallPassed = false;
      overallStatus = aggregateStatus;
    }
    for (const reason of aggregateReasons) {
      if (!allReasons.includes(reason)) allReasons.push(reason);
    }
  }

  if (overallPassed && aggregated.total === 0) {
    overallStatus = 'passed_no_mutants';
  }

  const receipt = {
    schema_version: 1,
    gate: 'diff-mutants',
    status: overallStatus,
    passed: overallPassed,
    ...refs,
    all_changed_files_count: all_changed_count,
    production_rust_files,
    manifest_runs: manifestRuns,
    mutants: aggregated,
    missed_details: allMissedDetails,
    reasons: allReasons,
    policy,
  };

  writeReceipt(options.receiptOut, receipt);
  return receipt;
}

function writeReceipt(receiptOut, receipt) {
  if (!receiptOut) return;
  const resolved = path.resolve(receiptOut);
  fs.mkdirSync(path.dirname(resolved), { recursive: true });
  fs.writeFileSync(resolved, JSON.stringify(receipt, null, 2) + '\n', 'utf8');
}

function parseNonNegativeInt(raw, flagName) {
  const n = Number(raw);
  if (!Number.isInteger(n) || n < 0) {
    throw new Error(`invalid ${flagName} "${raw}": expected non-negative integer`);
  }
  return n;
}

function printHelp() {
  process.stdout.write(
    [
      'Usage: node scripts/diff-mutants.mjs [options]',
      '',
      'Options:',
      '  --base <ref>             Base git ref (default: origin/main or main)',
      '  --head <ref>             Head git ref (default: HEAD)',
      '  --repo <dir>             Repository root (default: cwd)',
      '  --runner <path>          Pluggable runner executable or .mjs script',
      '  --target-dir <dir>       CARGO_TARGET_DIR to reuse',
      '  --timeout <secs>         Per-mutant test timeout in seconds',
      '  --max-timeouts <N>       Maximum allowed timeout mutants (default: 0)',
      '  --max-unviable <N>       Maximum allowed unviable mutants (default: unset)',
      '  --min-mutants <N>        Minimum required generated mutants (default: 0)',
      '  --allow-all-unviable     Do not fail when 100% of generated mutants are unviable',
      '  --receipt-out <path>     Write structured JSON receipt to file',
      '  -h, --help               Show this help',
      '',
    ].join('\n'),
  );
}

function main(argv) {
  const { values, positionals } = parseArgs({
    args: argv,
    allowPositionals: true,
    options: {
      base: { type: 'string' },
      head: { type: 'string' },
      repo: { type: 'string' },
      runner: { type: 'string' },
      'target-dir': { type: 'string' },
      timeout: { type: 'string' },
      'max-timeouts': { type: 'string' },
      'max-unviable': { type: 'string' },
      'min-mutants': { type: 'string' },
      'allow-all-unviable': { type: 'boolean', default: false },
      'receipt-out': { type: 'string' },
      help: { type: 'boolean', short: 'h', default: false },
    },
  });

  if (values.help) {
    printHelp();
    return;
  }

  const options = {
    base: values.base ?? null,
    head: values.head ?? 'HEAD',
    repo: values.repo ?? process.cwd(),
    runner: values.runner ?? null,
    targetDir: values['target-dir'] ?? null,
    timeoutSecs: values.timeout != null ? parseNonNegativeInt(values.timeout, '--timeout') : null,
    maxTimeouts:
      values['max-timeouts'] != null
        ? parseNonNegativeInt(values['max-timeouts'], '--max-timeouts')
        : 0,
    maxUnviable:
      values['max-unviable'] != null
        ? parseNonNegativeInt(values['max-unviable'], '--max-unviable')
        : null,
    minMutants:
      values['min-mutants'] != null
        ? parseNonNegativeInt(values['min-mutants'], '--min-mutants')
        : 0,
    allowAllUnviable: values['allow-all-unviable'],
    receiptOut: values['receipt-out'] ?? null,
    extraArgs: positionals,
  };

  const receipt = runDiffMutants(options);
  process.stdout.write(JSON.stringify(receipt, null, 2) + '\n');
  if (!receipt.passed) process.exitCode = 1;
}

function findReceiptOutArg(argv) {
  for (let i = 0; i < argv.length; i++) {
    if (argv[i] === '--receipt-out' && i + 1 < argv.length) return argv[i + 1];
    if (argv[i].startsWith('--receipt-out=')) return argv[i].slice('--receipt-out='.length);
  }
  return null;
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const cliArgs = process.argv.slice(2);
  try {
    main(cliArgs);
  } catch (err) {
    const errorReceipt = {
      schema_version: 1,
      gate: 'diff-mutants',
      status: 'failed_error',
      passed: false,
      reasons: [err instanceof Error ? err.message : String(err)],
    };
    try {
      writeReceipt(findReceiptOutArg(cliArgs), errorReceipt);
    } catch {
      // Preserve primary error reporting on stdout.
    }
    process.stdout.write(JSON.stringify(errorReceipt, null, 2) + '\n');
    process.exitCode = 1;
  }
}
