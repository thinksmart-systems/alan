import { test } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { createHash } from 'node:crypto';
import { execFileSync, spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import {
  isIgnoredBetaPath,
  extractBetaCommitSha,
  evaluateBetaDebounce,
  inspectRepoBetaDebounce,
} from './check-beta-debounce.mjs';

const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const DEBOUNCE_CLI = path.join(REPO_ROOT, 'scripts', 'check-beta-debounce.mjs');
const SCORECARD_CLI = path.join(REPO_ROOT, 'scripts', 'run-eval-scorecard.mjs');

const WORKFLOW_BETA = path.join(REPO_ROOT, '.github', 'workflows', 'release-beta.yml');
const WORKFLOW_PRODUCT_GATE = path.join(REPO_ROOT, '.github', 'workflows', '_product-gate.yml');
const WORKFLOW_RELEASE_BUILD = path.join(REPO_ROOT, '.github', 'workflows', '_release-build.yml');
const WORKFLOW_PROMOTE = path.join(REPO_ROOT, '.github', 'workflows', 'promote-stable.yml');
const WORKFLOW_DAILY = path.join(REPO_ROOT, '.github', 'workflows', 'daily-eval-promote.yml');
const JUSTFILE = path.join(REPO_ROOT, 'justfile');

const CLEAN_ENV = Object.fromEntries(Object.entries(process.env).filter(([k]) => !k.startsWith('GIT_')));

function makeTempDir(t, prefix = 'alan-release-wf-') {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), prefix));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  return dir;
}

function git(repo, ...args) {
  return execFileSync(
    'git',
    ['-C', repo, '-c', 'core.hooksPath=/dev/null', '-c', 'commit.gpgsign=false', ...args],
    {
      env: { ...CLEAN_ENV, HOME: repo, GIT_CONFIG_NOSYSTEM: '1' },
      encoding: 'utf8',
    },
  ).trim();
}

function initFixtureRepo(t) {
  const repo = makeTempDir(t, 'alan-debounce-repo-');
  git(repo, 'init', '-q', '-b', 'main');
  git(repo, 'config', 'user.email', 'test@alan.local');
  git(repo, 'config', 'user.name', 'Alan Test');
  fs.mkdirSync(path.join(repo, 'crates', 'alan', 'src'), { recursive: true });
  fs.writeFileSync(path.join(repo, 'crates', 'alan', 'src', 'main.rs'), 'fn main() {}\n');
  git(repo, 'add', '.');
  git(repo, 'commit', '-qm', 'initial');
  return repo;
}

function commitFile(repo, relPath, content, message) {
  const full = path.join(repo, relPath);
  fs.mkdirSync(path.dirname(full), { recursive: true });
  fs.writeFileSync(full, content);
  git(repo, 'add', relPath);
  git(repo, 'commit', '-qm', message);
  return git(repo, 'rev-parse', 'HEAD');
}

function assertValidWorkflowYaml(filePath) {
  const text = fs.readFileSync(filePath, 'utf8');
  const lines = text.split('\n');
  assert.ok(!text.includes('\t'), `${path.basename(filePath)} must not contain tabs`);
  assert.match(text, /^name:\s+\S+/m, `${path.basename(filePath)} missing top-level name`);
  assert.match(text, /^on:\s*$/m, `${path.basename(filePath)} missing top-level on:`);
  assert.match(text, /^jobs:\s*$/m, `${path.basename(filePath)} missing top-level jobs:`);
  // Ensure no direct shell interpolation of untrusted inputs inside run: lines.
  for (let i = 0; i < lines.length; i++) {
    assert.ok(
      !/\$\{\{\s*github\.event\.(?:issue|pull_request|comment|head_commit)/.test(lines[i]),
      `${path.basename(filePath)}:${i + 1} unsafe event interpolation`,
    );
  }
  return text;
}

test('Beta and Stable publish the same three CLI and Host targets and one Apple silicon app', () => {
  const build = assertValidWorkflowYaml(WORKFLOW_RELEASE_BUILD);
  const promote = assertValidWorkflowYaml(WORKFLOW_PROMOTE);
  const targets = ['aarch64-apple-darwin', 'x86_64-unknown-linux-gnu', 'aarch64-unknown-linux-gnu'];
  assert.deepEqual([...build.matchAll(/^\s+- target: (\S+)$/gm)].map(m => m[1]), targets);
  assert.equal(build.match(/--require-host-targets (\S+)/)?.[1], targets.join(','));
  assert.equal(build.match(/--require-app-targets (\S+)/)?.[1], targets[0]);
  assert.deepEqual(promote.match(/for target in (.+); do/)?.[1].split(' '), targets);
  assert.doesNotMatch(promote, /x86_64-apple-darwin/);
  for (const workflow of [build, promote]) {
    assert.match(workflow, /"\$\{#payload_assets\[@\]\}" -ne 20/);
  }
  for (const kind of ['', 'host-', 'app-']) {
    assert.ok(promote.includes(`'signing-proof-${kind}${targets[0]}.txt'`));
    assert.ok(promote.includes(`'notary-${kind}${targets[0]}.json'`));
  }
});

test('emergency rebuild preserves tagged Intel releases while rolling Beta can advance', () => {
  const build = fs.readFileSync(WORKFLOW_RELEASE_BUILD, 'utf8');
  const guard = build.match(/release_can_update\(\) \{[\s\S]*?\n          \}/)[0];
  const probe = (channel, response) => spawnSync('bash', ['-c', `
    gh() { printf '%s' "$RESPONSE"; }
    ${guard}
    release_can_update example
  `], { env: { ...CLEAN_ENV, CHANNEL: channel, RESPONSE: response } }).status;
  const intel = JSON.stringify({ assets: [{ name: 'alan-host-0.1.15-x86_64-apple-darwin.tar.gz' }] });
  assert.equal(probe('stable', intel), 2);
  assert.equal(probe('stable', '{}'), 2);
  assert.equal(probe('stable', intel.replace('apple-darwin', 'unknown-linux-gnu')), 0);
  assert.equal(probe('beta', intel), 0);
});

test('release-beta.yml uses hourly non-cancelling scheduled cadence + workflow_dispatch with early no-op guard skipping product & release', () => {
  const text = assertValidWorkflowYaml(WORKFLOW_BETA);
  const productGateText = assertValidWorkflowYaml(WORKFLOW_PRODUCT_GATE);
  const releaseBuildText = assertValidWorkflowYaml(WORKFLOW_RELEASE_BUILD);

  // Must NOT trigger on push: main anymore (debounced instead of push-storm).
  assert.doesNotMatch(text, /^\s{2}push:\s*$/m);
  assert.match(text, /^\s{2}schedule:\s*$/m);
  assert.match(text, /cron:\s*["']0 \* \* \* \*["']/);
  assert.doesNotMatch(text, /cron:\s*["']0 \*\/3 \* \* \*["']/);
  assert.match(text, /^\s{2}workflow_dispatch:\s*$/m);
  assert.match(text, /^\s{6}dry_run:\s*$/m);
  assert.match(text, /^\s{6}sign_macos:\s*$/m);

  // Hourly beta runs and their reusable product-gate/build/publish jobs must NEVER cancel an in-flight run.
  assert.match(text, /^concurrency:\n\s+group:\s*release-beta\n\s+cancel-in-progress:\s*false\s*$/m);
  assert.doesNotMatch(text, /^\s*cancel-in-progress:\s*(?:true|\$\{\{)/m);
  assert.match(
    productGateText,
    /^\s+concurrency:\n\s+group:[^\n]+release-beta-product-gate[^\n]*\n\s+cancel-in-progress:\s*false\s*$/m,
  );
  assert.doesNotMatch(productGateText, /^\s*cancel-in-progress:\s*(?:true|\$\{\{)/m);
  assert.match(
    releaseBuildText,
    /^\s+concurrency:\n\s+group:\s*release-build-\$\{\{\s*inputs\.channel\s*\}\}-\$\{\{\s*matrix\.target\s*\}\}\n\s+cancel-in-progress:\s*false\s*$/m,
  );
  assert.match(
    releaseBuildText,
    /^\s+concurrency:\n\s+group:\s*release-publish\n\s+cancel-in-progress:\s*false\n\s+queue:\s*max\s*$/m,
  );
  assert.doesNotMatch(releaseBuildText, /^\s*cancel-in-progress:\s*(?:true|\$\{\{)/m);

  // Early no-op guard invokes check-beta-debounce.mjs and skips product + release when should_build != true.
  assert.match(text, /node scripts\/check-beta-debounce\.mjs/);
  assert.match(text, /should_build:\s*\$\{\{\s*steps\.debounce\.outputs\.should_build\s*\}\}/);
  assert.match(
    text,
    /product:\n\s+needs:\s*\[prepare\]\n\s+if:\s*\$\{\{\s*needs\.prepare\.outputs\.should_build == 'true'\s*\}\}/,
  );
  assert.match(
    text,
    /release:\n\s+needs:\s*\[prepare, product\]\n\s+if:\s*\$\{\{\s*success\(\) && needs\.prepare\.outputs\.should_build == 'true'\s*\}\}/,
  );
});

test('promote-stable.yml preserves manual dispatch, supports workflow_call, and verifies exact-SHA Eval Receipt', () => {
  const text = assertValidWorkflowYaml(WORKFLOW_PROMOTE);

  assert.match(text, /^\s{2}workflow_dispatch:\s*$/m);
  assert.match(text, /^\s{2}workflow_call:\s*$/m);
  assert.match(text, /eval_receipt_artifact:/);
  assert.match(text, /require_eval_receipt:/);
  assert.match(text, /group:\s*release-publish/);
  assert.match(text, /cancel-in-progress:\s*false/);
  assert.match(text, /node scripts\/run-eval-scorecard\.mjs verify-receipt/);
  assert.match(text, /--expected-sha "\$beta_sha"/);
  assert.match(text, /--expected-beta-version "\$beta_ver"/);
});

test('daily-eval-promote.yml enforces no-op short-circuit, green cross-OS push CI, exact-SHA Eval, and auto-patch promotion', () => {
  const text = assertValidWorkflowYaml(WORKFLOW_DAILY);

  assert.match(text, /^\s{2}schedule:\s*$/m);
  assert.match(text, /^\s{2}workflow_dispatch:\s*$/m);
  assert.match(text, /dry_run:[\s\S]*?default:\s*true/);
  // No-op short-circuit when candidate_sha == stable_sha
  assert.match(text, /\[ "\$candidate_sha" = "\$stable_sha" \]/);
  assert.match(text, /should_eval=false/);
  // Fail-closed cross-OS push CI gate on main
  assert.match(text, /actions\/workflows\/ci\.yml\/runs\?head_sha=\$\{candidate_sha\}&event=push/);
  assert.match(text, /\.head_branch == "main"/);
  assert.match(text, /if \[ "\$ci_green" != "true" \]; then/);
  // Baseline receipt fetch filters main branch and verifies receipt before use
  assert.match(text, /\.workflow_run\.head_branch == "main"/);
  assert.match(text, /unzip -j -q -o "\$work\/receipt\.zip" eval-receipt\.json/);
  assert.match(text, /node scripts\/run-eval-scorecard\.mjs verify-receipt/);
  // Exact-SHA signed beta download + full git history for fixture extraction + live provider config wiring
  assert.match(text, /ref:\s*\$\{\{\s*needs\.prepare\.outputs\.candidate_sha\s*\}\}\n\s+fetch-depth:\s*0/);
  assert.match(text, /actual_sha="\$\(shasum -a 256/);
  assert.match(text, /ALAN_EVAL_API_URL:\s*\$\{\{\s*vars\.ALAN_EVAL_API_URL\s*\}\}/);
  assert.match(text, /ALAN_EVAL_MODEL:\s*\$\{\{\s*vars\.ALAN_EVAL_MODEL\s*\}\}/);
  assert.match(text, /node scripts\/run-eval-scorecard\.mjs next-version/);
  assert.match(text, /node scripts\/run-eval-scorecard\.mjs/);
  // Uploads both Eval Receipt and failure regression candidates
  assert.match(text, /name:\s*eval-receipt-\$\{\{\s*needs\.prepare\.outputs\.candidate_sha\s*\}\}/);
  assert.match(text, /name:\s*eval-regression-candidates-\$\{\{\s*needs\.prepare\.outputs\.candidate_sha\s*\}\}/);
  // Calls promote-stable.yml ONLY when should_eval == true && passed == true with require_eval_receipt: true
  assert.match(
    text,
    /promote:\n\s+name:.*\n\s+needs:\s*\[prepare, eval\]\n\s+if:\s*\$\{\{\s*needs\.prepare\.outputs\.should_eval == 'true' && needs\.eval\.outputs\.passed == 'true'\s*\}\}\n\s+uses:\s*\.\/\.github\/workflows\/promote-stable\.yml/,
  );
  assert.match(text, /require_eval_receipt:\s*true/);
});

test('justfile exposes eval recipe targeting scripts/run-eval-scorecard.mjs', () => {
  const text = fs.readFileSync(JUSTFILE, 'utf8');
  assert.match(text, /^eval \*args:\n\s+node scripts\/run-eval-scorecard\.mjs \{\{args\}\}/m);
});

test('isIgnoredBetaPath and extractBetaCommitSha handle ignored paths and target_sha/commit_sha fields', () => {
  assert.equal(isIgnoredBetaPath('docs/adr/0068.md'), true);
  assert.equal(isIgnoredBetaPath('openspec/changes/x/tasks.md'), true);
  assert.equal(isIgnoredBetaPath('website/src/index.ts'), true);
  assert.equal(isIgnoredBetaPath('apps/alan-ios/src/lib.rs'), true);
  assert.equal(isIgnoredBetaPath('README.md'), true);
  assert.equal(isIgnoredBetaPath('.github/workflows/codeql.yml'), true);

  assert.equal(isIgnoredBetaPath('crates/alan/src/main.rs'), false);
  assert.equal(isIgnoredBetaPath('crates/agent-engine/prompts/system.md'), false);
  assert.equal(isIgnoredBetaPath('crates/agent-engine/src/runtime/guardian_policy.md'), false);
  assert.equal(isIgnoredBetaPath('apps/alan-gui/src/main.rs'), false);
  assert.equal(isIgnoredBetaPath('apps/alan-gui/README.md'), false);
  assert.equal(isIgnoredBetaPath('.agents/skills/alan-external-control/SKILL.md'), false);
  assert.equal(isIgnoredBetaPath('scripts/run-eval-scorecard.mjs'), false);
  assert.equal(isIgnoredBetaPath('.github/workflows/release-beta.yml'), false);

  const sha = 'a'.repeat(40);
  assert.equal(extractBetaCommitSha({ target_sha: sha }), sha);
  assert.equal(extractBetaCommitSha({ commit_sha: sha }), sha);
  assert.equal(extractBetaCommitSha({ commit: 'abcdef1' }), 'abcdef1');
  assert.equal(extractBetaCommitSha(null), null);
});

test('scheduled beta debounce skips same SHA and ignored-only commits, builds eligible commits and manual dispatch', (t) => {
  const repo = initFixtureRepo(t);
  const baseSha = git(repo, 'rev-parse', 'HEAD');
  const betaLatestPath = path.join(makeTempDir(t), 'beta-latest.json');
  fs.writeFileSync(betaLatestPath, JSON.stringify({ target_sha: baseSha, version: '0.1.15-beta.1' }));

  // 1. Same SHA on schedule -> NO-OP
  const sameSha = inspectRepoBetaDebounce({
    repoRoot: repo,
    eventName: 'schedule',
    headRef: 'HEAD',
    betaLatestPath,
  });
  assert.equal(sameSha.should_build, false);
  assert.equal(sameSha.reason, 'same_sha');

  // 2. Manual dispatch on same SHA -> ALWAYS builds
  const manual = inspectRepoBetaDebounce({
    repoRoot: repo,
    eventName: 'workflow_dispatch',
    headRef: 'HEAD',
    betaLatestPath,
  });
  assert.equal(manual.should_build, true);
  assert.equal(manual.reason, 'manual_dispatch');

  // 3. Docs/OpenSpec/markdown/iOS-only commits on schedule -> NO-OP
  commitFile(repo, 'docs/notes.md', '# notes\n', 'docs only');
  commitFile(repo, 'openspec/changes/x/tasks.md', '- [x] done\n', 'openspec only');
  commitFile(repo, 'apps/alan-ios/src/lib.rs', 'pub fn ios() {}\n', 'ios only');
  const ignoredOnly = inspectRepoBetaDebounce({
    repoRoot: repo,
    eventName: 'schedule',
    headRef: 'HEAD',
    betaLatestPath,
  });
  assert.equal(ignoredOnly.should_build, false);
  assert.equal(ignoredOnly.reason, 'only_ignored_paths');
  assert.equal(ignoredOnly.changed_count, 3);

  // Verify CLI writes GITHUB_OUTPUT cleanly on no-op
  const ghOut = path.join(makeTempDir(t), 'github-output.txt');
  const cliSkip = spawnSync(
    process.execPath,
    [
      DEBOUNCE_CLI,
      '--repo',
      repo,
      '--event',
      'schedule',
      '--head-ref',
      'HEAD',
      '--beta-latest',
      betaLatestPath,
      '--github-output',
      ghOut,
    ],
    { encoding: 'utf8' },
  );
  assert.equal(cliSkip.status, 0, cliSkip.stderr);
  const outText = fs.readFileSync(ghOut, 'utf8');
  assert.match(outText, /^should_build=false$/m);
  assert.match(outText, /^reason=only_ignored_paths$/m);

  // 4. Compiled prompt markdown under crates/ triggers scheduled beta build!
  const promptSha = commitFile(
    repo,
    'crates/agent-engine/prompts/system.md',
    '# updated compiled system prompt\n',
    'update compiled prompt',
  );
  const compiledMd = inspectRepoBetaDebounce({
    repoRoot: repo,
    eventName: 'schedule',
    headRef: 'HEAD',
    betaLatestPath,
  });
  assert.equal(compiledMd.should_build, true);
  assert.equal(compiledMd.reason, 'eligible_changes');
  assert.deepEqual(compiledMd.eligible_files, ['crates/agent-engine/prompts/system.md']);

  // Advance beta manifest to promptSha, then land an eligible Rust commit -> builds!
  fs.writeFileSync(betaLatestPath, JSON.stringify({ target_sha: promptSha, version: '0.1.15-beta.2' }));
  commitFile(repo, 'crates/alan/src/main.rs', 'fn main() { println!("v2"); }\n', 'real code change');
  const eligible = inspectRepoBetaDebounce({
    repoRoot: repo,
    eventName: 'schedule',
    headRef: 'HEAD',
    betaLatestPath,
  });
  assert.equal(eligible.should_build, true);
  assert.equal(eligible.reason, 'eligible_changes');
  assert.deepEqual(eligible.eligible_files, ['crates/alan/src/main.rs']);

  // 5. No previous beta manifest -> schedule builds
  const noPrior = inspectRepoBetaDebounce({
    repoRoot: repo,
    eventName: 'schedule',
    headRef: 'HEAD',
    betaLatestPath: null,
  });
  assert.equal(noPrior.should_build, true);
  assert.equal(noPrior.reason, 'no_previous_beta');

  // 6. Unknown / non-ancestor previous SHA -> fail-open to build fresh beta
  const nonAncestor = evaluateBetaDebounce({
    eventName: 'schedule',
    headSha: baseSha,
    previousBetaSha: 'f'.repeat(40),
    isAncestor: false,
  });
  assert.equal(nonAncestor.should_build, true);
  assert.equal(nonAncestor.reason, 'previous_beta_not_ancestor');
});

test('daily-eval -> promote-stable handoff verifies exact-SHA Eval Receipt and auto-incremented patch SemVer', (t) => {
  const dir = makeTempDir(t);
  const candidateSha = 'c'.repeat(40);
  const driftedSha = 'd'.repeat(40);
  const betaVersion = '0.1.16-beta.20261229.99';

  const binPath = path.join(dir, 'alan');
  fs.writeFileSync(binPath, `#!/bin/sh\necho "alan ${betaVersion} (${candidateSha.slice(0, 7)})"\n`, {
    mode: 0o755,
  });
  const binSha = createHash('sha256').update(fs.readFileSync(binPath)).digest('hex');
  fs.writeFileSync(
    path.join(dir, 'manifest.json'),
    JSON.stringify({
      version: betaVersion,
      commit: candidateSha.slice(0, 7),
      target_sha: candidateSha,
      binary_sha256: binSha,
    }),
  );

  // Step 1: Compute next stable patch SemVer (0.1.15 -> 0.1.16) validated against beta_version base
  const nextRes = spawnSync(
    process.execPath,
    [
      SCORECARD_CLI,
      'next-version',
      '--stable-version',
      '0.1.15',
      '--cargo-version',
      '0.1.15',
      '--beta-version',
      betaVersion,
    ],
    { encoding: 'utf8' },
  );
  assert.equal(nextRes.status, 0, nextRes.stderr);
  assert.deepEqual(JSON.parse(nextRes.stdout), { version: '0.1.16', tag: 'v0.1.16' });

  // Step 2: Run scorecard with passing stub runner
  const stub = path.join(dir, 'pass-runner.mjs');
  fs.writeFileSync(stub, 'console.log(JSON.stringify({ status: "pass", cost_usd: 0.01, tool_steps: 2 }));\n');
  const receiptPath = path.join(dir, 'eval-receipt.json');
  const evalRes = spawnSync(
    process.execPath,
    [
      SCORECARD_CLI,
      '--candidate-sha',
      candidateSha,
      '--binary',
      binPath,
      '--beta-version',
      betaVersion,
      '--runner',
      `${process.execPath} ${stub}`,
      '--receipt-out',
      receiptPath,
    ],
    { encoding: 'utf8' },
  );
  assert.equal(evalRes.status, 0, evalRes.stderr);

  // Step 3: promote-stable verifies receipt against beta/latest.json SHA & version
  const verifyOk = spawnSync(
    process.execPath,
    [
      SCORECARD_CLI,
      'verify-receipt',
      '--receipt',
      receiptPath,
      '--expected-sha',
      candidateSha,
      '--expected-beta-version',
      betaVersion,
    ],
    { encoding: 'utf8' },
  );
  assert.equal(verifyOk.status, 0, verifyOk.stderr);

  // Step 4: If rolling beta moved to driftedSha between eval and promote, promote-stable fails closed!
  const verifyDrift = spawnSync(
    process.execPath,
    [
      SCORECARD_CLI,
      'verify-receipt',
      '--receipt',
      receiptPath,
      '--expected-sha',
      driftedSha,
      '--expected-beta-version',
      betaVersion,
    ],
    { encoding: 'utf8' },
  );
  assert.notEqual(verifyDrift.status, 0);
  const driftReport = JSON.parse(verifyDrift.stdout);
  assert.equal(driftReport.ok, false);
  assert.ok(driftReport.errors.some((e) => e.includes('does not match expected SHA')));
});
