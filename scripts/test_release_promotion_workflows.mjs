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
import {
  PRODUCT_JOB_NAME,
  evaluateCiProductGate,
  pollCiProductGate,
} from './check-ci-product-gate.mjs';

const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const DEBOUNCE_CLI = path.join(REPO_ROOT, 'scripts', 'check-beta-debounce.mjs');
const SCORECARD_CLI = path.join(REPO_ROOT, 'scripts', 'run-eval-scorecard.mjs');

const WORKFLOW_BETA = path.join(REPO_ROOT, '.github', 'workflows', 'release-beta.yml');
const WORKFLOW_RELEASE = path.join(REPO_ROOT, '.github', 'workflows', 'release.yml');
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
  assert.match(build, /^  build-macos-signed:\n[\s\S]*?RELEASE_TARGET:\s*aarch64-apple-darwin/m);
  assert.match(build, /^  build-macos-unsigned:\n[\s\S]*?RELEASE_TARGET:\s*aarch64-apple-darwin/m);
  assert.deepEqual([...build.matchAll(/^\s+- target: (\S+)$/gm)].map(m => m[1]), targets.slice(1));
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

test('release-beta.yml uses non-cancelling push: main + workflow_dispatch with early no-op guard skipping product & release', () => {
  const text = assertValidWorkflowYaml(WORKFLOW_BETA);
  const productGateText = assertValidWorkflowYaml(WORKFLOW_PRODUCT_GATE);
  const releaseBuildText = assertValidWorkflowYaml(WORKFLOW_RELEASE_BUILD);

  // Trigger immediately on push to main (coalesced by non-cancelling concurrency + debounce), not cron schedule.
  assert.match(text, /^\s{2}push:\n(?:\s+#.*\n)*\s{4}branches:\n\s{6}- main\s*$/m);
  assert.doesNotMatch(text, /^\s{2}schedule:\s*$/m);
  assert.doesNotMatch(text, /^\s+-\s*cron:/m);
  assert.match(text, /^\s{2}workflow_dispatch:\s*$/m);
  assert.match(text, /^\s{6}dry_run:\s*$/m);
  assert.match(text, /^\s{6}sign_macos:\s*$/m);

  // Beta runs and their reusable product-gate/build/publish jobs must NEVER cancel an in-flight run.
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

  // Early no-op guard downloads beta/latest.json on non-manual events, invokes check-beta-debounce.mjs,
  // records Debounced No-Op summary, and skips the entire release build + parallel product gate when should_build != true.
  assert.match(text, /if \[ "\$EVENT_NAME" != "workflow_dispatch" \]; then/);
  assert.match(text, /Release Beta — Debounced No-Op/);
  assert.match(text, /node scripts\/check-beta-debounce\.mjs/);
  assert.match(text, /should_build:\s*\$\{\{\s*steps\.debounce\.outputs\.should_build\s*\}\}/);
  assert.doesNotMatch(
    text,
    /^\s{2}product:\s*$/m,
    'release-beta.yml must not run product serially ahead of _release-build.yml',
  );
  assert.match(
    text,
    /release:\n\s+needs:\s*\[prepare\]\n\s+if:\s*\$\{\{\s*needs\.prepare\.outputs\.should_build == 'true'\s*\}\}[\s\S]*?uses:\s*\.\/\.github\/workflows\/_release-build\.yml[\s\S]*?run_product_gate:\s*true/,
  );
});

test('release-beta runs product E2E (or exact-SHA reuse) in parallel with builds while gating publish fail-closed and enforcing environment: release', () => {
  const beta = assertValidWorkflowYaml(WORKFLOW_BETA);
  const release = assertValidWorkflowYaml(WORKFLOW_RELEASE);
  const build = assertValidWorkflowYaml(WORKFLOW_RELEASE_BUILD);
  const productGate = assertValidWorkflowYaml(WORKFLOW_PRODUCT_GATE);
  const promote = assertValidWorkflowYaml(WORKFLOW_PROMOTE);

  // _release-build.yml accepts optional run_product_gate (default false), checks exact-SHA ci.yml reuse
  // in parallel with builds, and falls back to _product-gate.yml when ci.yml did not already cover target_sha.
  assert.match(
    build,
    /run_product_gate:\n\s+description:[^\n]+\n\s+type:\s*boolean\n\s+required:\s*false\n\s+default:\s*false/,
  );
  const productReuseBlock = build.match(/^  product-reuse:\n([\s\S]*?)\n  product:/m)?.[1];
  assert.ok(productReuseBlock, 'expected parallel product-reuse job before product job in _release-build.yml');
  assert.match(productReuseBlock, /if:\s*\$\{\{\s*inputs\.run_product_gate\s*\}\}/);
  assert.match(productReuseBlock, /node scripts\/check-ci-product-gate\.mjs/);
  assert.doesNotMatch(productReuseBlock, /^\s+needs:/m, 'product-reuse job must not wait on build');

  const productJobBlock = build.match(/^  product:\n([\s\S]*?)\n  build-macos-signed:/m)?.[1];
  assert.ok(productJobBlock, 'expected fallback product job before build-macos-signed in _release-build.yml');
  assert.match(productJobBlock, /needs:\s*\[product-reuse\]/);
  assert.match(productJobBlock, /if:\s*\$\{\{\s*inputs\.run_product_gate && needs\.product-reuse\.outputs\.reused != 'true'\s*\}\}/);
  assert.match(productJobBlock, /uses:\s*\.\/\.github\/workflows\/_product-gate\.yml/);
  assert.match(productJobBlock, /target_sha:\s*\$\{\{\s*inputs\.target_sha\s*\}\}/);

  // Signed macOS build and live Publish jobs are strictly isolated behind static `environment: release`,
  // while unsigned dry-run and manifest verification jobs stay outside `environment: release` for branch dry-runs.
  const signedMacBlock = build.match(/^  build-macos-signed:\n([\s\S]*?)\n  build-macos-unsigned:/m)?.[1];
  assert.ok(signedMacBlock, 'expected build-macos-signed job in _release-build.yml');
  assert.match(signedMacBlock, /if:\s*\$\{\{\s*inputs\.should_sign_macos\s*\}\}/);
  assert.match(signedMacBlock, /^    environment:\s*release\s*$/m);
  assert.match(signedMacBlock, /\.\/scripts\/notarize-macos-batch\.sh/);

  const unsignedMacBlock = build.match(/^  build-macos-unsigned:\n([\s\S]*?)\n  build:/m)?.[1];
  assert.ok(unsignedMacBlock, 'expected build-macos-unsigned job in _release-build.yml');
  assert.match(unsignedMacBlock, /if:\s*\$\{\{\s*!inputs\.should_sign_macos\s*\}\}/);
  assert.doesNotMatch(unsignedMacBlock, /^    environment:/m);
  assert.match(unsignedMacBlock, /save-if:\s*false/);

  const linuxBuildBlock = build.match(/^  build:\n([\s\S]*?)\n  release:/m)?.[1];
  assert.ok(linuxBuildBlock, 'expected Linux build job in _release-build.yml');
  assert.doesNotMatch(linuxBuildBlock, /^    environment:/m);
  assert.match(linuxBuildBlock, /tool:\s*mold/);
  assert.match(linuxBuildBlock, /RUSTFLAGS=-C link-arg=-fuse-ld=mold/);

  const releaseBlock = build.match(/^  release:\n([\s\S]*?)\n  publish:/m)?.[1];
  assert.ok(releaseBlock, 'expected release job before publish job in _release-build.yml');
  assert.doesNotMatch(releaseBlock, /^    environment:/m);

  const publishBlock = build.match(/^  publish:\n([\s\S]*)$/m)?.[1];
  assert.ok(publishBlock, 'expected publish job in _release-build.yml');
  assert.match(publishBlock, /needs:\s*\[release\]/);
  assert.match(publishBlock, /if:\s*\$\{\{\s*inputs\.should_publish\s*\}\}/);
  assert.match(publishBlock, /^    environment:\s*release\s*$/m);
  assert.match(
    publishBlock,
    /GH_REPO:\s*\$\{\{\s*github\.repository\s*\}\}/,
    'publish job skips checkout and must set GH_REPO for all gh release commands',
  );

  // promote-stable.yml keeps read-only dry-run promote outside `environment: release` and guards live publish.
  const promoteJobBlock = promote.match(/^  promote:\n([\s\S]*?)\n  publish:/m)?.[1];
  const promotePublishBlock = promote.match(/^  publish:\n([\s\S]*)$/m)?.[1];
  assert.ok(promoteJobBlock && promotePublishBlock, 'promote-stable.yml must separate promote and publish jobs');
  assert.doesNotMatch(promoteJobBlock, /^    environment:/m);
  assert.match(promotePublishBlock, /if:\s*\$\{\{\s*!inputs\.dry_run\s*\}\}/);
  assert.match(promotePublishBlock, /^    environment:\s*release\s*$/m);

  // Final Manifest & Verify Release strictly depends on all build & product-gate jobs and evaluates fail-closed.
  const manifestIfMatch = build.match(
    /^  release:\n\s+name:\s*Manifest & Verify Release\n\s+needs:\s*\[build, build-macos-signed, build-macos-unsigned, product-reuse, product\]\n\s+if:\s*\$\{\{\s*([^\n]+?)\s*\}\}/m,
  );
  assert.ok(manifestIfMatch, 'expected fail-closed needs and if: on Manifest & Verify Release');
  const manifestExpr = manifestIfMatch[1];
  assert.match(manifestExpr, /\balways\(\)/, 'if: must include always() so skipped conditional branches can pass');
  assert.match(manifestExpr, /!cancelled\(\)/, 'if: must fail closed on cancelled runs');

  // Evaluate the exact workflow expression across all truth-table outcomes.
  const evalGate = ({
    runProductGate = true,
    shouldSignMacos = true,
    buildResult = 'success',
    signedMacResult = shouldSignMacos ? 'success' : 'skipped',
    unsignedMacResult = shouldSignMacos ? 'skipped' : 'success',
    productReuseResult = runProductGate ? 'success' : 'skipped',
    reusedOutput = 'true',
    productResult = runProductGate ? (reusedOutput === 'true' ? 'skipped' : 'success') : 'skipped',
    cancelled = false,
  }) => {
    const jsExpr = manifestExpr
      .replace(/\balways\(\)/g, 'true')
      .replace(/\bcancelled\(\)/g, String(cancelled))
      .replace(/\binputs\.run_product_gate\b/g, String(runProductGate))
      .replace(/\binputs\.should_sign_macos\b/g, String(shouldSignMacos))
      .replace(/\bneeds\.build\.result\b/g, JSON.stringify(buildResult))
      .replace(/\bneeds\.build-macos-signed\.result\b/g, JSON.stringify(signedMacResult))
      .replace(/\bneeds\.build-macos-unsigned\.result\b/g, JSON.stringify(unsignedMacResult))
      .replace(/\bneeds\.product-reuse\.result\b/g, JSON.stringify(productReuseResult))
      .replace(/\bneeds\.product-reuse\.outputs\.reused\b/g, JSON.stringify(reusedOutput))
      .replace(/\bneeds\.product\.result\b/g, JSON.stringify(productResult));
    assert.match(
      jsExpr,
      /^[!&|() '"a-zA-Z=]+$/,
      `unexpected tokens in translated gate expression: ${jsExpr}`,
    );
    return Boolean(new Function(`return (${jsExpr});`)());
  };

  // Valid Beta paths: signed or unsigned macOS, with either reused CI product gate or direct fallback product gate.
  assert.equal(evalGate({ runProductGate: true, shouldSignMacos: true, reusedOutput: 'true', productResult: 'skipped' }), true);
  assert.equal(evalGate({ runProductGate: true, shouldSignMacos: true, reusedOutput: 'false', productResult: 'success' }), true);
  assert.equal(evalGate({ runProductGate: true, shouldSignMacos: false, reusedOutput: 'false', productResult: 'success' }), true);

  // Valid Stable paths (run_product_gate = false): both product-reuse and product skipped.
  assert.equal(evalGate({ runProductGate: false, shouldSignMacos: true }), true);
  assert.equal(evalGate({ runProductGate: false, shouldSignMacos: false }), true);

  // Fail-closed checks: failed/cancelled/skipped product-reuse, spoofed reused output, skipped fallback product,
  // failed macOS/Linux builds, cancelled run, or unexpected product execution on Stable.
  assert.equal(evalGate({ runProductGate: true, productReuseResult: 'failure', reusedOutput: 'false', productResult: 'skipped' }), false);
  assert.equal(evalGate({ runProductGate: true, productReuseResult: 'skipped', reusedOutput: 'true', productResult: 'skipped' }), false);
  assert.equal(evalGate({ runProductGate: true, productReuseResult: 'success', reusedOutput: '', productResult: 'skipped' }), false);
  assert.equal(evalGate({ runProductGate: true, productReuseResult: 'success', reusedOutput: 'false', productResult: 'skipped' }), false);
  assert.equal(evalGate({ runProductGate: true, productReuseResult: 'success', reusedOutput: 'false', productResult: 'failure' }), false);
  assert.equal(evalGate({ runProductGate: true, productReuseResult: 'success', reusedOutput: 'true', productResult: 'failure' }), false);
  for (const bad of ['failure', 'cancelled', 'skipped']) {
    assert.equal(evalGate({ buildResult: bad }), false, `must fail closed when build=${bad}`);
    assert.equal(evalGate({ shouldSignMacos: true, signedMacResult: bad }), false, `must fail closed when signed macOS=${bad}`);
    assert.equal(evalGate({ shouldSignMacos: false, unsignedMacResult: bad }), false, `must fail closed when unsigned macOS=${bad}`);
  }
  assert.equal(evalGate({ cancelled: true }), false, 'must fail closed when cancelled');
  assert.equal(evalGate({ runProductGate: false, productResult: 'failure' }), false, 'stable must fail closed if product unexpectedly failed');

  // Beta-only fast release Cargo profile must run strictly on channel == 'beta' BEFORE Swatinem/rust-cache,
  // must NOT enable cross-crate `lto=thin`, must set DEBUG=0, and must not affect release.yml Stable.
  const betaProfileIdx = build.indexOf('name: Configure beta fast release Cargo profile');
  const macCacheIdx = build.indexOf('name: Cache Cargo dependencies (macOS CLI + GUI)');
  assert.ok(betaProfileIdx > 0 && macCacheIdx > betaProfileIdx, 'beta Cargo profile step must precede rust-cache');
  assert.match(
    build,
    /name:\s*Configure beta fast release Cargo profile\n\s+if:\s*inputs\.channel == 'beta'[\s\S]*?CARGO_PROFILE_RELEASE_OPT_LEVEL=2[\s\S]*?CARGO_PROFILE_RELEASE_LTO=off[\s\S]*?CARGO_PROFILE_RELEASE_CODEGEN_UNITS=64[\s\S]*?CARGO_PROFILE_RELEASE_DEBUG=0/,
  );
  const buildNonComment = build
    .split('\n')
    .filter((line) => !line.trimStart().startsWith('#'))
    .join('\n');
  assert.doesNotMatch(buildNonComment, /CARGO_PROFILE_RELEASE_LTO\s*[:=]\s*["']?thin["']?/);
  assert.match(release, /channel:\s*stable/);
  assert.doesNotMatch(release, /CARGO_PROFILE_RELEASE_/);
  assert.match(beta, /channel:\s*beta/);

  // SHA-pinned Rust toolchain + rust-cache covering BOTH `.` and `apps/alan-gui` on macOS with main-only save-if, plus release-tools cache.
  assert.match(build, /uses:\s*dtolnay\/rust-toolchain@[0-9a-f]{40}/);
  assert.match(
    build,
    /name:\s*Cache Cargo dependencies \(macOS CLI \+ GUI\)\n\s+uses:\s*Swatinem\/rust-cache@[0-9a-f]{40}[\s\S]*?shared-key:\s*release-\$\{\{\s*inputs\.channel\s*\}\}-aarch64-apple-darwin[\s\S]*?save-if:\s*\$\{\{\s*github\.ref == 'refs\/heads\/main'\s*\}\}[\s\S]*?workspaces:\s*\|\n\s+\.\n\s+apps\/alan-gui/,
  );
  assert.match(
    build,
    /name:\s*Cache release-tools Cargo dependencies\n\s+uses:\s*Swatinem\/rust-cache@[0-9a-f]{40}[\s\S]*?shared-key:\s*release-tools[\s\S]*?save-if:\s*\$\{\{\s*github\.ref == 'refs\/heads\/main'\s*\}\}[\s\S]*?workspaces:\s*scripts\/release-tools/,
  );
  assert.match(
    beta,
    /name:\s*Cache release-tools Cargo dependencies\n\s+if:\s*\$\{\{\s*steps\.debounce\.outputs\.should_build == 'true'\s*\}\}\n\s+uses:\s*Swatinem\/rust-cache@[0-9a-f]{40}[\s\S]*?shared-key:\s*release-tools[\s\S]*?save-if:\s*\$\{\{\s*github\.ref == 'refs\/heads\/main'\s*\}\}[\s\S]*?workspaces:\s*scripts\/release-tools/,
  );

  // _product-gate.yml reuses its cached `.` and `apps/alan-gui` targets via prebuilt binary flags.
  assert.match(productGate, /--prebuilt-bin "\$cli_bin"/);
  assert.match(productGate, /--prebuilt-gui-bin "\$gui_bin"/);
  assert.match(productGate, /--prebuilt-gui-tests "\$gui_tests"/);
});

test('promote-stable.yml preserves manual dispatch, supports workflow_call, and verifies exact-SHA Eval Receipt', () => {
  const text = assertValidWorkflowYaml(WORKFLOW_PROMOTE);

  assert.match(text, /^\s{2}workflow_dispatch:\s*$/m);
  assert.match(text, /^\s{2}workflow_call:\s*$/m);
  assert.match(text, /eval_receipt_artifact:/);
  assert.match(text, /eval_receipt_release_asset:/);
  assert.match(text, /eval_receipt_sha256:/);
  assert.equal((text.match(/^\s{6}eval_receipt_release_asset:\s*$/gm) ?? []).length, 2, 'eval_receipt_release_asset must exist on workflow_dispatch and workflow_call');
  assert.equal((text.match(/^\s{6}eval_receipt_sha256:\s*$/gm) ?? []).length, 2, 'eval_receipt_sha256 must exist on workflow_dispatch and workflow_call');
  assert.match(text, /require_eval_receipt:/);
  assert.match(text, /inputs\.eval_receipt_release_asset != ''/);
  assert.match(text, /group:\s*release-publish/);
  assert.match(text, /cancel-in-progress:\s*false/);
  assert.match(text, /node scripts\/run-eval-scorecard\.mjs verify-receipt/);
  assert.match(text, /--expected-sha "\$beta_sha"/);
  assert.match(text, /--expected-beta-version "\$beta_ver"/);
  assert.match(text, /actions\/workflows\/ci\.yml\/runs\?head_sha=\$\{target_sha\}&event=push/);
});

test('promote-stable.yml verify_eval_receipt_gate enforces release-asset regex, SHA binding, SHA-256 pin, verify-receipt, and green main push ci.yml', (t) => {
  const promote = assertValidWorkflowYaml(WORKFLOW_PROMOTE);
  const sha256Fn = promote.match(/sha256_file\(\) \{[\s\S]*?\n          \}/)?.[0];
  const ciFn = promote.match(/verify_cross_os_ci_green\(\) \{[\s\S]*?\n          \}/)?.[0];
  const gateFn = promote.match(/verify_eval_receipt_gate\(\) \{[\s\S]*?\n          \}/)?.[0];
  assert.ok(sha256Fn, 'expected sha256_file() in promote-stable.yml');
  assert.ok(ciFn, 'expected verify_cross_os_ci_green() in promote-stable.yml');
  assert.ok(gateFn, 'expected verify_eval_receipt_gate() in promote-stable.yml');

  const dir = makeTempDir(t, 'alan-promote-receipt-gate-');
  const betaSha = 'e'.repeat(40);
  const otherSha = 'f'.repeat(40);
  const betaVersion = '0.1.16-beta.20261231.7';
  const assetName = `eval-receipt-${betaSha}.json`;

  const binPath = path.join(dir, 'alan');
  fs.writeFileSync(binPath, `#!/bin/sh\necho "alan ${betaVersion} (${betaSha.slice(0, 7)})"\n`, { mode: 0o755 });
  const binSha = createHash('sha256').update(fs.readFileSync(binPath)).digest('hex');
  fs.writeFileSync(
    path.join(dir, 'manifest.json'),
    JSON.stringify({ version: betaVersion, commit: betaSha.slice(0, 7), target_sha: betaSha, binary_sha256: binSha }),
  );
  const stub = path.join(dir, 'pass-runner.mjs');
  fs.writeFileSync(stub, 'console.log(JSON.stringify({ status: "pass", cost_usd: 0.01, tool_steps: 2 }));\n');
  const validReceiptPath = path.join(dir, assetName);
  const genRes = spawnSync(
    process.execPath,
    [SCORECARD_CLI, '--candidate-sha', betaSha, '--binary', binPath, '--beta-version', betaVersion, '--runner', `${process.execPath} ${stub}`, '--receipt-out', validReceiptPath],
    { encoding: 'utf8' },
  );
  assert.equal(genRes.status, 0, genRes.stderr);
  const validReceiptBytes = fs.readFileSync(validReceiptPath);
  const validReceiptSha256 = createHash('sha256').update(validReceiptBytes).digest('hex');

  const runGate = ({
    artifact = '', runId = '', releaseAsset = '', receiptSha256 = '', requireReceipt = 'true',
    receiptContent = validReceiptBytes,
    ciRuns = [{ head_sha: betaSha, head_branch: 'main', event: 'push', status: 'completed', conclusion: 'success' }],
    seedArtifact = false,
  } = {}) => {
    const runnerTemp = makeTempDir(t, 'alan-promote-runner-');
    const work = path.join(runnerTemp, 'alan-promote');
    fs.mkdirSync(path.join(work, 'beta-assets'), { recursive: true });
    fs.writeFileSync(path.join(work, 'beta-assets', 'latest.json'), JSON.stringify({ target_sha: betaSha, version: betaVersion }));
    const assetSource = path.join(runnerTemp, 'remote-asset.json');
    fs.writeFileSync(assetSource, receiptContent);
    if (seedArtifact) {
      fs.mkdirSync(path.join(work, 'eval-receipt'), { recursive: true });
      fs.writeFileSync(path.join(work, 'eval-receipt', 'eval-receipt.json'), receiptContent);
    }
    const callLog = path.join(runnerTemp, 'gh-calls.log');
    const res = spawnSync(
      'bash',
      ['-euo', 'pipefail', '-c', `
        work="$RUNNER_TEMP/alan-promote"
        gh() {
          printf 'GH:%s\\n' "$*" >> "$CALL_LOG"
          if [ "$1" = "release" ] && [ "$2" = "download" ] && [ "$3" = "beta" ]; then
            local out_dir="" pat=""; shift 3
            while [ "$#" -gt 0 ]; do
              case "$1" in --dir) out_dir="$2"; shift 2 ;; --pattern) pat="$2"; shift 2 ;; *) shift ;; esac
            done
            cp "$ASSET_SOURCE" "$out_dir/$pat"; return 0
          fi
          if [ "$1" = "api" ]; then printf '%s' "$CI_RUNS_JSON"; return 0; fi
          return 99
        }
        ${sha256Fn}
        ${ciFn}
        ${gateFn}
        verify_eval_receipt_gate
      `],
      {
        cwd: REPO_ROOT,
        env: {
          ...CLEAN_ENV, RUNNER_TEMP: runnerTemp, GITHUB_REPOSITORY: 'thinksmart-systems/alan', GH_TOKEN: 'test-token',
          CALL_LOG: callLog, ASSET_SOURCE: assetSource, CI_RUNS_JSON: JSON.stringify({ workflow_runs: ciRuns }),
          INPUT_EVAL_RECEIPT_ARTIFACT: artifact, INPUT_EVAL_RECEIPT_RUN_ID: runId,
          INPUT_EVAL_RECEIPT_RELEASE_ASSET: releaseAsset, INPUT_EVAL_RECEIPT_SHA256: receiptSha256,
          INPUT_REQUIRE_EVAL_RECEIPT: requireReceipt,
        },
        encoding: 'utf8',
      },
    );
    return { ...res, calls: fs.existsSync(callLog) ? fs.readFileSync(callLog, 'utf8') : '' };
  };

  // 1. Valid release asset + matching SHA-256 + green main push ci.yml -> PASS
  const okPinned = runGate({ releaseAsset: assetName, receiptSha256: validReceiptSha256 });
  assert.equal(okPinned.status, 0, okPinned.stderr);
  assert.match(okPinned.calls, new RegExp(`GH:release download beta --dir .* --pattern ${assetName} --clobber`));
  assert.match(okPinned.calls, new RegExp(`GH:api repos/thinksmart-systems/alan/actions/workflows/ci\\.yml/runs\\?head_sha=${betaSha}&event=push`));

  // 2. Valid release asset without optional eval_receipt_sha256 -> PASS
  const okUnpinned = runGate({ releaseAsset: assetName });
  assert.equal(okUnpinned.status, 0, okUnpinned.stderr);

  // 3. Invalid asset filename (glob / traversal / uppercase) -> FAIL CLOSED before gh release download
  for (const badAsset of ['../eval-receipt.json', 'eval-receipt-*.json', `eval-receipt-${'E'.repeat(40)}.json`, 'eval-receipt-short.json']) {
    const bad = runGate({ releaseAsset: badAsset });
    assert.notEqual(bad.status, 0, `expected failure for bad asset ${badAsset}`);
    assert.doesNotMatch(bad.calls, /GH:release download/);
  }

  // 4. Embedded asset SHA != beta/latest.json target_sha -> FAIL CLOSED before download
  const wrongSha = runGate({ releaseAsset: `eval-receipt-${otherSha}.json` });
  assert.notEqual(wrongSha.status, 0);
  assert.match(wrongSha.stderr, /does not match beta latest\.json target_sha/);
  assert.doesNotMatch(wrongSha.calls, /GH:release download/);

  // 5. Mismatched or uppercase eval_receipt_sha256 -> FAIL CLOSED
  const badHash = runGate({ releaseAsset: assetName, receiptSha256: '0'.repeat(64) });
  assert.notEqual(badHash.status, 0);
  assert.match(badHash.stderr, /does not match pinned eval_receipt_sha256/);
  const upperHash = runGate({ releaseAsset: assetName, receiptSha256: validReceiptSha256.toUpperCase() });
  assert.notEqual(upperHash.status, 0);
  assert.match(upperHash.stderr, /expected lowercase 64-hex/);

  // 6. Red / non-main / PR-only ci.yml -> FAIL CLOSED even when receipt itself passed!
  const redCi = runGate({
    releaseAsset: assetName,
    receiptSha256: validReceiptSha256,
    ciRuns: [{ head_sha: betaSha, head_branch: 'main', event: 'push', status: 'completed', conclusion: 'failure' }],
  });
  assert.notEqual(redCi.status, 0);
  assert.match(redCi.stderr, /cross-OS CI.*has no completed successful run/);

  const wrongBranchCi = runGate({
    releaseAsset: assetName,
    receiptSha256: validReceiptSha256,
    ciRuns: [{ head_sha: betaSha, head_branch: 'feat/other', event: 'push', status: 'completed', conclusion: 'success' }],
  });
  assert.notEqual(wrongBranchCi.status, 0);

  // 7. Mutual exclusion & missing source fail closed
  const both = runGate({ artifact: `eval-receipt-${betaSha}`, releaseAsset: assetName, seedArtifact: true });
  assert.notEqual(both.status, 0);
  assert.match(both.stderr, /specify only one of eval_receipt_artifact or eval_receipt_release_asset/);

  const shaWithoutAsset = runGate({ artifact: `eval-receipt-${betaSha}`, receiptSha256: validReceiptSha256, seedArtifact: true });
  assert.notEqual(shaWithoutAsset.status, 0);
  assert.match(shaWithoutAsset.stderr, /eval_receipt_sha256 requires eval_receipt_release_asset/);

  const missingBoth = runGate({ requireReceipt: 'true' });
  assert.notEqual(missingBoth.status, 0);
  assert.match(missingBoth.stderr, /requires eval_receipt_artifact or eval_receipt_release_asset/);

  // 8. Existing workflow_call eval_receipt_artifact path still passes with green ci.yml
  const okArtifact = runGate({ artifact: `eval-receipt-${betaSha}`, seedArtifact: true });
  assert.equal(okArtifact.status, 0, okArtifact.stderr);
});

test('daily-eval-promote.yml comments out schedule for local launchd driver while keeping workflow_dispatch and all safety gates intact', () => {
  const text = assertValidWorkflowYaml(WORKFLOW_DAILY);

  assert.doesNotMatch(text, /^\s{2}schedule:\s*$/m, 'cron schedule must be commented out in favor of local launchd driver');
  assert.match(text, /#\s*schedule:/);
  assert.match(text, /#\s*-\s*cron:\s*"0 6 \* \* \*"/);
  assert.match(text, /scripts\/run-local-daily-eval\.mjs/);
  assert.match(text, /launchd/);
  assert.match(text, /\/mnt\/llm/);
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
  // Self-hosted / configurable runner + fail-closed refs/heads/main guard before checkout
  assert.match(text, /runs-on:\s*\$\{\{\s*fromJSON\(vars\.ALAN_EVAL_RUNS_ON \|\| '\["macos-latest"\]'\)\s*\}\}/);
  const guardIdx = text.indexOf('Enforce trusted main ref and trigger on Eval runner');
  const evalCheckoutIdx = text.indexOf('ref: ${{ needs.prepare.outputs.candidate_sha }}');
  assert.ok(guardIdx > 0 && evalCheckoutIdx > guardIdx, 'self-hosted main/trigger guard must precede eval checkout');
  assert.match(text, /if \[ "\$REF" != "refs\/heads\/main" \]; then/);
  assert.match(text, /if \[ "\$EVENT_NAME" != "schedule" \] && \[ "\$EVENT_NAME" != "workflow_dispatch" \]; then/);
  // Exact-SHA OS/arch-aware beta download + rolling-beta drift check + zero-API-key /mnt/llm env wiring
  assert.match(text, /ref:\s*\$\{\{\s*needs\.prepare\.outputs\.candidate_sha\s*\}\}\n\s+fetch-depth:\s*0/);
  assert.doesNotMatch(text, /\.targets\["aarch64-apple-darwin"\]/);
  assert.match(text, /resolve_eval_target_triple "\$\(uname -s\)" "\$\(uname -m\)"/);
  assert.match(text, /actual_sha="\$\(sha256_file "\$work\/download\/\$eval_asset"\)"/);
  assert.match(text, /ALAN_EVAL_ACCOUNT:\s*\$\{\{\s*vars\.ALAN_EVAL_ACCOUNT\s*\}\}/);
  assert.match(text, /ALAN_EVAL_REASONING_EFFORT:\s*\$\{\{\s*vars\.ALAN_EVAL_REASONING_EFFORT\s*\}\}/);
  assert.match(text, /ALAN_AP_SOCKET:\s*\$\{\{\s*vars\.ALAN_AP_SOCKET\s*\}\}/);
  assert.match(text, /ALAN_EVAL_API_URL:\s*\$\{\{\s*vars\.ALAN_EVAL_API_URL\s*\}\}/);
  assert.match(text, /ALAN_EVAL_MODEL:\s*\$\{\{\s*vars\.ALAN_EVAL_MODEL\s*\}\}/);
  const dryRunIdx = text.indexOf('if [ "$DRY_RUN" = "true" ]; then');
  const customRunnerIdx = text.indexOf('elif [ -n "${ALAN_EVAL_RUNNER:-}" ]; then');
  assert.ok(dryRunIdx > 0 && customRunnerIdx > dryRunIdx, 'DRY_RUN=true must take precedence over ALAN_EVAL_RUNNER');
  assert.match(text, /node scripts\/run-eval-scorecard\.mjs next-version/);
  assert.match(text, /node scripts\/run-eval-scorecard\.mjs/);
  // Execute extracted `resolve_eval_target_triple()` across macOS/Linux/unsupported platforms
  const resolveTargetFn = text.match(/resolve_eval_target_triple\(\) \{[\s\S]*?\n          \}/)?.[0];
  assert.ok(resolveTargetFn, 'expected resolve_eval_target_triple() helper in daily-eval-promote.yml');
  const runResolveTarget = (osName, archName) =>
    spawnSync('bash', ['-euo', 'pipefail', '-c', `${resolveTargetFn}\nresolve_eval_target_triple "$1" "$2"`, '_', osName, archName], {
      env: CLEAN_ENV,
      encoding: 'utf8',
    });
  assert.equal(runResolveTarget('Darwin', 'arm64').stdout.trim(), 'aarch64-apple-darwin');
  assert.equal(runResolveTarget('Linux', 'aarch64').stdout.trim(), 'aarch64-unknown-linux-gnu');
  assert.equal(runResolveTarget('Linux', 'arm64').stdout.trim(), 'aarch64-unknown-linux-gnu');
  assert.equal(runResolveTarget('Linux', 'x86_64').stdout.trim(), 'x86_64-unknown-linux-gnu');
  assert.notEqual(runResolveTarget('Darwin', 'x86_64').status, 0);
  assert.notEqual(runResolveTarget('Linux', 'riscv64').status, 0);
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

test('push and schedule beta debounce skip same SHA and ignored-only commits, catch intermediate code commits under docs HEAD, and honor manual dispatch', (t) => {
  const repo = initFixtureRepo(t);
  const baseSha = git(repo, 'rev-parse', 'HEAD');
  const betaLatestPath = path.join(makeTempDir(t), 'beta-latest.json');
  fs.writeFileSync(betaLatestPath, JSON.stringify({ target_sha: baseSha, version: '0.1.15-beta.1' }));

  // 1. Same SHA on both push and schedule -> NO-OP
  for (const eventName of ['push', 'schedule']) {
    const sameSha = inspectRepoBetaDebounce({
      repoRoot: repo,
      eventName,
      headRef: 'HEAD',
      betaLatestPath,
    });
    assert.equal(sameSha.should_build, false, `${eventName} same SHA must skip`);
    assert.equal(sameSha.reason, 'same_sha');
  }

  // 2. Manual dispatch on same SHA -> ALWAYS builds
  const manual = inspectRepoBetaDebounce({
    repoRoot: repo,
    eventName: 'workflow_dispatch',
    headRef: 'HEAD',
    betaLatestPath,
  });
  assert.equal(manual.should_build, true);
  assert.equal(manual.reason, 'manual_dispatch');

  // 3. Docs/OpenSpec/markdown/iOS-only commits on push & schedule -> NO-OP
  commitFile(repo, 'docs/notes.md', '# notes\n', 'docs only');
  commitFile(repo, 'openspec/changes/x/tasks.md', '- [x] done\n', 'openspec only');
  commitFile(repo, 'apps/alan-ios/src/lib.rs', 'pub fn ios() {}\n', 'ios only');
  for (const eventName of ['push', 'schedule']) {
    const ignoredOnly = inspectRepoBetaDebounce({
      repoRoot: repo,
      eventName,
      headRef: 'HEAD',
      betaLatestPath,
    });
    assert.equal(ignoredOnly.should_build, false, `${eventName} ignored-only must skip`);
    assert.equal(ignoredOnly.reason, 'only_ignored_paths');
    assert.equal(ignoredOnly.changed_count, 3);
  }

  // Verify CLI writes GITHUB_OUTPUT cleanly on push no-op
  const ghOut = path.join(makeTempDir(t), 'github-output.txt');
  const cliSkip = spawnSync(
    process.execPath,
    [
      DEBOUNCE_CLI,
      '--repo',
      repo,
      '--event',
      'push',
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

  // 4. Compiled prompt markdown under crates/ triggers debounced beta build on push & schedule!
  const promptSha = commitFile(
    repo,
    'crates/agent-engine/prompts/system.md',
    '# updated compiled system prompt\n',
    'update compiled prompt',
  );
  for (const eventName of ['push', 'schedule']) {
    const compiledMd = inspectRepoBetaDebounce({
      repoRoot: repo,
      eventName,
      headRef: 'HEAD',
      betaLatestPath,
    });
    assert.equal(compiledMd.should_build, true, `${eventName} compiled prompt must build`);
    assert.equal(compiledMd.reason, 'eligible_changes');
    assert.deepEqual(compiledMd.eligible_files, ['crates/agent-engine/prompts/system.md']);
  }

  // 5. Intermediate eligible code commit followed by a docs-only HEAD commit inside previous_beta_sha..HEAD
  // MUST still build on push (crucial when GitHub concurrency coalesces intermediate pushes!).
  fs.writeFileSync(betaLatestPath, JSON.stringify({ target_sha: promptSha, version: '0.1.15-beta.2' }));
  commitFile(repo, 'crates/alan/src/main.rs', 'fn main() { println!("v2"); }\n', 'real code change');
  commitFile(repo, 'docs/changelog.md', '# latest docs commit\n', 'docs follow-up on HEAD');
  const coalescedPush = inspectRepoBetaDebounce({
    repoRoot: repo,
    eventName: 'push',
    headRef: 'HEAD',
    betaLatestPath,
  });
  assert.equal(coalescedPush.should_build, true);
  assert.equal(coalescedPush.reason, 'eligible_changes');
  assert.equal(coalescedPush.changed_count, 2);
  assert.deepEqual(coalescedPush.eligible_files, ['crates/alan/src/main.rs']);

  // Verify CLI writes should_build=true on coalesced push
  const ghOutBuild = path.join(makeTempDir(t), 'github-output-build.txt');
  const cliBuild = spawnSync(
    process.execPath,
    [
      DEBOUNCE_CLI,
      '--repo',
      repo,
      '--event',
      'push',
      '--head-ref',
      'HEAD',
      '--beta-latest',
      betaLatestPath,
      '--github-output',
      ghOutBuild,
    ],
    { encoding: 'utf8' },
  );
  assert.equal(cliBuild.status, 0, cliBuild.stderr);
  const buildOutText = fs.readFileSync(ghOutBuild, 'utf8');
  assert.match(buildOutText, /^should_build=true$/m);
  assert.match(buildOutText, /^reason=eligible_changes$/m);

  // 6. No previous beta manifest -> push & schedule build
  for (const eventName of ['push', 'schedule']) {
    const noPrior = inspectRepoBetaDebounce({
      repoRoot: repo,
      eventName,
      headRef: 'HEAD',
      betaLatestPath: null,
    });
    assert.equal(noPrior.should_build, true);
    assert.equal(noPrior.reason, 'no_previous_beta');
  }

  // 7. Unknown / non-ancestor previous SHA -> fail-open to build fresh beta
  for (const eventName of ['push', 'schedule']) {
    const nonAncestor = evaluateBetaDebounce({
      eventName,
      headSha: baseSha,
      previousBetaSha: 'f'.repeat(40),
      isAncestor: false,
    });
    assert.equal(nonAncestor.should_build, true);
    assert.equal(nonAncestor.reason, 'previous_beta_not_ancestor');
  }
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

test('rolling beta and stable tag updates fall back to optional RELEASE_PUBLISH_TOKEN via Git Refs API and release.yml skips promoted tags', (t) => {
  const build = assertValidWorkflowYaml(WORKFLOW_RELEASE_BUILD);
  const beta = assertValidWorkflowYaml(WORKFLOW_BETA);
  const promote = assertValidWorkflowYaml(WORKFLOW_PROMOTE);
  const release = assertValidWorkflowYaml(WORKFLOW_RELEASE);

  // Release workflows keep default `github.token` for normal release API calls, mint a
  // short-lived single-repo GitHub App token strictly on live publish when `MERGE_QUEUE_APP_ID`
  // is configured, and pass it (or legacy `secrets.RELEASE_PUBLISH_TOKEN`) for `workflows`-permission fallback.
  assert.match(beta, /uses:\s*\.\/\.github\/workflows\/_release-build\.yml[\s\S]*?secrets:\s*inherit/);
  assert.match(
    build,
    /id:\s*release_app_token\n\s+if:\s*inputs\.should_publish && inputs\.channel == 'beta' && vars\.MERGE_QUEUE_APP_ID != ''\n\s+uses:\s*actions\/create-github-app-token@[0-9a-f]{40}/,
  );
  assert.match(build, /client-id:\s*\$\{\{\s*vars\.MERGE_QUEUE_APP_ID\s*\}\}/);
  assert.doesNotMatch(build, /^\s+app-id:/m, '_release-build.yml must not use deprecated app-id input');
  assert.match(build, /private-key:\s*\$\{\{\s*secrets\.MERGE_QUEUE_APP_PRIVATE_KEY\s*\}\}/);
  assert.match(build, /permission-contents:\s*write/);
  assert.match(build, /permission-workflows:\s*write/);
  assert.match(build, /GH_TOKEN:\s*\$\{\{\s*github\.token\s*\}\}/);
  assert.match(
    build,
    /RELEASE_PUBLISH_TOKEN:\s*\$\{\{\s*steps\.release_app_token\.outputs\.token \|\| secrets\.RELEASE_PUBLISH_TOKEN\s*\}\}/,
  );
  assert.doesNotMatch(build, /git push origin refs\/tags\/beta/);
  assert.match(
    promote,
    /id:\s*release_app_token\n\s+if:\s*\$\{\{\s*!inputs\.dry_run && vars\.MERGE_QUEUE_APP_ID != ''\s*\}\}\n\s+uses:\s*actions\/create-github-app-token@[0-9a-f]{40}/,
  );
  assert.match(promote, /client-id:\s*\$\{\{\s*vars\.MERGE_QUEUE_APP_ID\s*\}\}/);
  assert.doesNotMatch(promote, /^\s+app-id:/m, 'promote-stable.yml must not use deprecated app-id input');
  assert.match(promote, /private-key:\s*\$\{\{\s*secrets\.MERGE_QUEUE_APP_PRIVATE_KEY\s*\}\}/);
  assert.match(promote, /permission-contents:\s*write/);
  assert.match(promote, /permission-workflows:\s*write/);
  assert.match(promote, /GH_TOKEN:\s*\$\{\{\s*github\.token\s*\}\}/);
  assert.match(
    promote,
    /RELEASE_PUBLISH_TOKEN:\s*\$\{\{\s*steps\.release_app_token\.outputs\.token \|\| secrets\.RELEASE_PUBLISH_TOKEN\s*\}\}/,
  );
  assert.doesNotMatch(promote, /git push origin "refs\/tags\/\$\{TAG\}"/);

  // Emergency rebuild workflow must skip promoted tags before `prepare stable` and `_release-build.yml`.
  assert.match(release, /should_build:\s*\$\{\{\s*steps\.promotion_guard\.outputs\.should_build\s*\}\}/);
  assert.match(release, /if:\s*steps\.promotion_guard\.outputs\.should_build == 'true'/);
  assert.match(
    release,
    /release:\n\s+needs:\s*prepare\n\s+if:\s*\$\{\{\s*needs\.prepare\.outputs\.should_build == 'true'\s*\}\}\n\s+uses:\s*\.\/\.github\/workflows\/_release-build\.yml/,
  );

  // Extract and execute `update_beta_tag()` from `_release-build.yml` under mocked `gh` scenarios.
  const updateBetaFn = build.match(/update_beta_tag\(\) \{[\s\S]*?\n          \}/)?.[0];
  assert.ok(updateBetaFn, 'expected update_beta_tag() helper in _release-build.yml');
  const runUpdateBeta = (env) => {
    const logFile = path.join(makeTempDir(t, 'beta-tag-log-'), 'calls.log');
    const res = spawnSync(
      'bash',
      [
        '-euo',
        'pipefail',
        '-c',
        `
        gh() {
          printf 'TOKEN=%s CALL:%s\\n' "\${GH_TOKEN:-}" "$*" >> "$CALL_LOG"
          if [ "$1" = "api" ] && [ "$2" = "repos/$GITHUB_REPOSITORY/git/ref/tags/beta" ]; then
            if [ -n "\${GET_STDERR:-}" ]; then printf '%s\\n' "$GET_STDERR" >&2; fi
            printf '%s' "$GET_BODY"
            return "$GET_RC"
          fi
          if [ "$1" = "api" ] && [ "$2" = "--method" ] && { [ "$3" = "PATCH" ] || [ "$3" = "POST" ]; }; then
            if [ "\${GH_TOKEN:-}" = "pat-token" ]; then
              printf '%s' "$PAT_MUTATE_BODY" >&2
              return "$PAT_MUTATE_RC"
            fi
            printf '%s' "$MUTATE_BODY" >&2
            return "$MUTATE_RC"
          fi
          return 99
        }
        ${updateBetaFn}
        update_beta_tag
        `,
      ],
      {
        env: {
          ...CLEAN_ENV,
          CALL_LOG: logFile,
          GITHUB_REPOSITORY: 'thinksmart-systems/alan',
          TARGET_SHA: '2'.repeat(40),
          GH_TOKEN: 'default-token',
          RELEASE_PUBLISH_TOKEN: '',
          GET_RC: '0',
          GET_STDERR: 'warning: simulated gh stderr notice',
          GET_BODY: JSON.stringify({ object: { type: 'commit', sha: '1'.repeat(40) } }),
          MUTATE_RC: '0',
          MUTATE_BODY: '{}',
          PAT_MUTATE_RC: '0',
          PAT_MUTATE_BODY: '{}',
          ...env,
        },
        encoding: 'utf8',
      },
    );
    return { ...res, calls: fs.existsSync(logFile) ? fs.readFileSync(logFile, 'utf8') : '' };
  };

  // 1. Existing beta already at TARGET_SHA -> clean no-op without PATCH (even if gh emits stderr notices)
  const alreadyCurrent = runUpdateBeta({
    GET_BODY: JSON.stringify({ object: { type: 'commit', sha: '2'.repeat(40) } }),
  });
  assert.equal(alreadyCurrent.status, 0, alreadyCurrent.stderr);
  assert.match(alreadyCurrent.stdout, /Rolling beta tag already points to/);
  assert.doesNotMatch(alreadyCurrent.calls, /CALL:api --method PATCH/);

  // 2. Existing beta at older SHA -> force-patches refs/tags/beta using default token first
  const advanced = runUpdateBeta({ RELEASE_PUBLISH_TOKEN: 'pat-token' });
  assert.equal(advanced.status, 0, advanced.stderr);
  assert.match(
    advanced.calls,
    /TOKEN=default-token CALL:api --method PATCH repos\/thinksmart-systems\/alan\/git\/refs\/tags\/beta -f sha=2{40} -F force=true/,
  );
  assert.doesNotMatch(advanced.calls, /TOKEN=pat-token/);

  // 3. Missing beta tag (HTTP 404) -> creates refs/tags/beta via POST
  const created = runUpdateBeta({ GET_RC: '1', GET_STDERR: 'gh: Not Found (HTTP 404)', GET_BODY: '' });
  assert.equal(created.status, 0, created.stderr);
  assert.match(
    created.calls,
    /TOKEN=default-token CALL:api --method POST repos\/thinksmart-systems\/alan\/git\/refs -f ref=refs\/tags\/beta -f sha=2{40}/,
  );

  // 4. Lookup fails with HTTP 500 -> fails closed without attempting POST
  const lookupErr = runUpdateBeta({ GET_RC: '1', GET_STDERR: 'gh: Internal Server Error (HTTP 500)', GET_BODY: '' });
  assert.notEqual(lookupErr.status, 0);
  assert.doesNotMatch(lookupErr.calls, /CALL:api --method POST/);

  // 5. GitHub rejects default token with `workflows` permission -> retries with RELEASE_PUBLISH_TOKEN and succeeds
  const wfFallbackOk = runUpdateBeta({
    RELEASE_PUBLISH_TOKEN: 'pat-token',
    MUTATE_RC: '1',
    MUTATE_BODY:
      'gh: refusing to allow a GitHub App to create or update workflow `.github/workflows/_release-build.yml` without `workflows` permission (HTTP 422)',
  });
  assert.equal(wfFallbackOk.status, 0, wfFallbackOk.stderr);
  assert.match(wfFallbackOk.calls, /TOKEN=default-token CALL:api --method PATCH/);
  assert.match(wfFallbackOk.calls, /TOKEN=pat-token CALL:api --method PATCH/);

  // 6. GitHub rejects PATCH due to missing `workflows` permission with no secret -> actionable hint
  const wfDeniedDefault = runUpdateBeta({
    MUTATE_RC: '1',
    MUTATE_BODY:
      'gh: refusing to allow a GitHub App to create or update workflow `.github/workflows/_release-build.yml` without `workflows` permission (HTTP 422)',
  });
  assert.notEqual(wfDeniedDefault.status, 0);
  assert.match(wfDeniedDefault.stderr, /Configure repository secret RELEASE_PUBLISH_TOKEN/);
  assert.match(wfDeniedDefault.stderr, /Workflows: Read and write/);

  // 7. RELEASE_PUBLISH_TOKEN fallback also lacks `workflows` permission -> actionable token hint
  const wfDeniedSecret = runUpdateBeta({
    RELEASE_PUBLISH_TOKEN: 'pat-token',
    MUTATE_RC: '1',
    MUTATE_BODY:
      'gh: refusing to allow a GitHub App to create or update workflow `.github/workflows/_release-build.yml` without `workflows` permission (HTTP 422)',
    PAT_MUTATE_RC: '1',
    PAT_MUTATE_BODY:
      'gh: refusing to allow a GitHub App to create or update workflow `.github/workflows/_release-build.yml` without `workflows` permission (HTTP 422)',
  });
  assert.notEqual(wfDeniedSecret.status, 0);
  assert.match(wfDeniedSecret.stderr, /RELEASE_PUBLISH_TOKEN lacks 'Workflows: Read and write'/);

  // Extract and execute `create_stable_tag()` from `promote-stable.yml` under mocked `gh`.
  const createStableFn = promote.match(/create_stable_tag\(\) \{[\s\S]*?\n          \}/)?.[0];
  assert.ok(createStableFn, 'expected create_stable_tag() helper in promote-stable.yml');
  const runCreateStable = (env) => {
    const dir = makeTempDir(t, 'stable-tag-log-');
    const logFile = path.join(dir, 'calls.log');
    const payloadFile = path.join(dir, 'tag-payload.json');
    const res = spawnSync(
      'bash',
      [
        '-euo',
        'pipefail',
        '-c',
        `
        gh() {
          printf 'TOKEN=%s CALL:%s\\n' "\${GH_TOKEN:-}" "$*" >> "$CALL_LOG"
          if [ "$1" = "api" ] && [ "$3" = "POST" ] && [ "$4" = "repos/$GITHUB_REPOSITORY/git/tags" ]; then
            cat > "$TAG_PAYLOAD_FILE"
            printf 'warning: simulated gh stderr notice\\n' >&2
            printf '{"sha":"%s"}' "$TAG_OBJ_SHA"
            return 0
          fi
          if [ "$1" = "api" ] && [ "$3" = "POST" ] && [ "$4" = "repos/$GITHUB_REPOSITORY/git/refs" ]; then
            if [ "\${GH_TOKEN:-}" = "pat-token" ]; then
              printf '%s' "$PAT_REF_BODY" >&2
              return "$PAT_REF_RC"
            fi
            printf '%s' "$REF_BODY" >&2
            return "$REF_RC"
          fi
          return 99
        }
        ${createStableFn}
        create_stable_tag
        `,
      ],
      {
        env: {
          ...CLEAN_ENV,
          CALL_LOG: logFile,
          TAG_PAYLOAD_FILE: payloadFile,
          GITHUB_REPOSITORY: 'thinksmart-systems/alan',
          GH_TOKEN: 'default-token',
          RELEASE_PUBLISH_TOKEN: '',
          TAG: 'v0.1.16',
          TARGET_SHA: '3'.repeat(40),
          PROMOTED_FROM: '0.1.16-beta.20261230.1',
          TAG_OBJ_SHA: '4'.repeat(40),
          REF_RC: '0',
          REF_BODY: '{}',
          PAT_REF_RC: '0',
          PAT_REF_BODY: '{}',
          ...env,
        },
        encoding: 'utf8',
      },
    );
    return {
      ...res,
      calls: fs.existsSync(logFile) ? fs.readFileSync(logFile, 'utf8') : '',
      tagPayload: fs.existsSync(payloadFile) ? JSON.parse(fs.readFileSync(payloadFile, 'utf8')) : null,
    };
  };

  // Routine promotion succeeds with default github.token (never touches RELEASE_PUBLISH_TOKEN)
  const stableOk = runCreateStable({ RELEASE_PUBLISH_TOKEN: 'pat-token' });
  assert.equal(stableOk.status, 0, stableOk.stderr);
  assert.match(stableOk.calls, /TOKEN=default-token CALL:api --method POST repos\/thinksmart-systems\/alan\/git\/tags --input -/);
  assert.match(
    stableOk.calls,
    /TOKEN=default-token CALL:api --method POST repos\/thinksmart-systems\/alan\/git\/refs -f ref=refs\/tags\/v0\.1\.16 -f sha=4{40}/,
  );
  assert.doesNotMatch(stableOk.calls, /TOKEN=pat-token/);
  assert.equal(stableOk.tagPayload.tag, 'v0.1.16');
  assert.equal(stableOk.tagPayload.object, '3'.repeat(40));
  assert.equal(stableOk.tagPayload.type, 'commit');
  assert.equal(stableOk.tagPayload.tagger.name, 'github-actions[bot]');

  // Workflows-permission error falls back to RELEASE_PUBLISH_TOKEN for POST /git/refs
  const stableFallbackOk = runCreateStable({
    RELEASE_PUBLISH_TOKEN: 'pat-token',
    REF_RC: '1',
    REF_BODY: 'gh: refusing to allow a GitHub App to create or update workflow without `workflows` permission (HTTP 422)',
  });
  assert.equal(stableFallbackOk.status, 0, stableFallbackOk.stderr);
  assert.match(stableFallbackOk.calls, /TOKEN=default-token CALL:api --method POST repos\/thinksmart-systems\/alan\/git\/refs/);
  assert.match(stableFallbackOk.calls, /TOKEN=pat-token CALL:api --method POST repos\/thinksmart-systems\/alan\/git\/refs/);

  // Non-workflow error (e.g. Reference already exists) fails closed without retrying PAT
  const stableNonWfErr = runCreateStable({
    RELEASE_PUBLISH_TOKEN: 'pat-token',
    REF_RC: '1',
    REF_BODY: 'gh: Reference already exists (HTTP 422)',
  });
  assert.notEqual(stableNonWfErr.status, 0);
  assert.doesNotMatch(stableNonWfErr.calls, /TOKEN=pat-token/);

  // Workflows-permission error without RELEASE_PUBLISH_TOKEN emits actionable remediation
  const stableWfDenied = runCreateStable({
    REF_RC: '1',
    REF_BODY: 'gh: refusing to allow a GitHub App to create or update workflow without `workflows` permission (HTTP 422)',
  });
  assert.notEqual(stableWfDenied.status, 0);
  assert.match(stableWfDenied.stderr, /Configure repository secret RELEASE_PUBLISH_TOKEN/);

  // End-to-end producer -> consumer check: feed the exact tag payload from `create_stable_tag()`
  // into a real git annotated tag and verify `release.yml`'s `inspect_tag_promotion_status()`
  // classifies promoted tags as `promoted` and human/lightweight tags as `not_promoted`.
  const inspectTagFn = release.match(/inspect_tag_promotion_status\(\) \{[\s\S]*?\n          \}/)?.[0];
  assert.ok(inspectTagFn, 'expected inspect_tag_promotion_status() helper in release.yml');
  const repo = initFixtureRepo(t);
  const headSha = git(repo, 'rev-parse', 'HEAD');
  const tagObjInput = [
    `object ${headSha}`,
    `type ${stableOk.tagPayload.type}`,
    `tag ${stableOk.tagPayload.tag}`,
    `tagger ${stableOk.tagPayload.tagger.name} <${stableOk.tagPayload.tagger.email}> 1798302069 +0000`,
    '',
    stableOk.tagPayload.message,
    '',
  ].join('\n');
  const createdTagSha = execFileSync('git', ['-C', repo, 'mktag'], {
    input: tagObjInput,
    encoding: 'utf8',
    env: { ...CLEAN_ENV, HOME: repo, GIT_CONFIG_NOSYSTEM: '1' },
  }).trim();
  git(repo, 'update-ref', `refs/tags/${stableOk.tagPayload.tag}`, createdTagSha);
  git(repo, 'tag', '-a', 'v0.1.17', '-m', 'Release v0.1.17');
  git(repo, 'tag', 'v0.1.18');
  const botNonPromotedSha = execFileSync('git', ['-C', repo, 'mktag'], {
    input: [
      `object ${headSha}`,
      'type commit',
      'tag v0.1.19',
      'tagger github-actions[bot] <41898282+github-actions[bot]@users.noreply.github.com> 1798302069 +0000',
      '',
      'Release v0.1.19',
      '',
    ].join('\n'),
    encoding: 'utf8',
    env: { ...CLEAN_ENV, HOME: repo, GIT_CONFIG_NOSYSTEM: '1' },
  }).trim();
  git(repo, 'update-ref', 'refs/tags/v0.1.19', botNonPromotedSha);

  const runInspect = (tag) =>
    spawnSync('bash', ['-euo', 'pipefail', '-c', `${inspectTagFn}\ninspect_tag_promotion_status "$1"`, '_', tag], {
      cwd: repo,
      env: { ...CLEAN_ENV, HOME: repo, GIT_CONFIG_NOSYSTEM: '1' },
      encoding: 'utf8',
    });

  const promotedCheck = runInspect('v0.1.16');
  assert.equal(promotedCheck.status, 0, promotedCheck.stderr);
  assert.equal(promotedCheck.stdout.trim(), 'promoted');

  const humanAnnotated = runInspect('v0.1.17');
  assert.equal(humanAnnotated.status, 0, humanAnnotated.stderr);
  assert.equal(humanAnnotated.stdout.trim(), 'not_promoted');

  const lightweight = runInspect('v0.1.18');
  assert.equal(lightweight.status, 0, lightweight.stderr);
  assert.equal(lightweight.stdout.trim(), 'not_promoted');

  const botNonPromoted = runInspect('v0.1.19');
  assert.equal(botNonPromoted.status, 0, botNonPromoted.stderr);
  assert.equal(botNonPromoted.stdout.trim(), 'not_promoted');

  // Missing ref with no origin remote must fail closed (non-zero) instead of silently rebuilding.
  const missingTag = runInspect('v0.1.99');
  assert.notEqual(missingTag.status, 0);
});

test('check-ci-product-gate.mjs reuses exact-SHA main push ci.yml passes, fails closed on CI failure, and falls back safely', async () => {
  const sha = 'a'.repeat(40);
  const otherSha = 'b'.repeat(40);

  // 1. Completed passing product gate on exact SHA + main + push -> reused
  assert.deepEqual(
    evaluateCiProductGate({
      targetSha: sha,
      gitRef: 'refs/heads/main',
      runs: [{ id: 101, head_sha: sha, head_branch: 'main', event: 'push', status: 'completed', created_at: '2027-01-02T10:00:00Z' }],
      getJobs: () => [{ id: 201, name: PRODUCT_JOB_NAME, status: 'completed', conclusion: 'success' }],
    }),
    { state: 'reused', reason: 'ci_product_gate_passed', ci_run_id: '101', ci_job_id: '201' },
  );

  // 2. Failed or cancelled product gate -> fail closed (never fall back silently to mask failure)
  for (const conclusion of ['failure', 'cancelled', 'timed_out']) {
    const res = evaluateCiProductGate({
      targetSha: sha,
      gitRef: 'refs/heads/main',
      runs: [{ id: 102, head_sha: sha, head_branch: 'main', event: 'push', status: 'completed', created_at: '2027-01-02T10:00:00Z' }],
      getJobs: () => [{ id: 202, name: PRODUCT_JOB_NAME, status: 'completed', conclusion }],
    });
    assert.equal(res.state, 'failed', `expected fail-closed for conclusion=${conclusion}`);
  }

  // 3. Skipped product job (e.g. docs/coalesced commit) -> fallback to direct _product-gate.yml
  assert.deepEqual(
    evaluateCiProductGate({
      targetSha: sha,
      gitRef: 'refs/heads/main',
      runs: [{ id: 103, head_sha: sha, head_branch: 'main', event: 'push', status: 'completed', created_at: '2027-01-02T10:00:00Z' }],
      getJobs: () => [{ id: 203, name: 'product', status: 'completed', conclusion: 'skipped' }],
    }),
    { state: 'fallback', reason: 'ci_product_skipped', ci_run_id: '103', ci_job_id: '203' },
  );

  // 4. Non-main ref -> immediate fallback without trusting PR/branch runs
  assert.equal(
    evaluateCiProductGate({
      targetSha: sha,
      gitRef: 'refs/heads/feat/dry-run',
      runs: [{ id: 104, head_sha: sha, head_branch: 'main', event: 'push', status: 'completed' }],
      getJobs: () => [{ id: 204, name: PRODUCT_JOB_NAME, status: 'completed', conclusion: 'success' }],
    }).state,
    'fallback',
  );

  // 5. Wrong event (pull_request), wrong branch, or wrong SHA are never trusted
  assert.equal(
    evaluateCiProductGate({
      targetSha: sha,
      gitRef: 'refs/heads/main',
      runs: [
        { id: 105, head_sha: sha, head_branch: 'main', event: 'pull_request', status: 'completed' },
        { id: 106, head_sha: sha, head_branch: 'feat/other', event: 'push', status: 'completed' },
        { id: 107, head_sha: otherSha, head_branch: 'main', event: 'push', status: 'completed' },
      ],
      getJobs: () => [{ id: 205, name: PRODUCT_JOB_NAME, status: 'completed', conclusion: 'success' }],
    }).state,
    'wait',
  );

  // 6. Polling transitions from in_progress -> success cleanly
  let ticks = 0;
  let clock = 0;
  const polledPass = await pollCiProductGate({
    repo: 'thinksmart-systems/alan',
    targetSha: sha,
    gitRef: 'refs/heads/main',
    eventName: 'push',
    pollIntervalSeconds: 1,
    noRunGraceSeconds: 5,
    maxWaitSeconds: 60,
    fetchRuns: async () => [{ id: 301, head_sha: sha, head_branch: 'main', event: 'push', status: ticks >= 2 ? 'completed' : 'in_progress' }],
    fetchJobs: async () => {
      ticks += 1;
      return [{ id: 401, name: PRODUCT_JOB_NAME, status: ticks >= 2 ? 'completed' : 'in_progress', conclusion: ticks >= 2 ? 'success' : null }];
    },
    sleep: async (ms) => { clock += ms; },
    now: () => clock,
  });
  assert.equal(polledPass.reused, true);
  assert.equal(polledPass.failed, false);
  assert.equal(polledPass.ci_run_id, '301');

  // 7. Missing ci.yml run past grace window falls back to direct _product-gate.yml
  let graceClock = 0;
  const polledNoRun = await pollCiProductGate({
    repo: 'thinksmart-systems/alan',
    targetSha: sha,
    gitRef: 'refs/heads/main',
    eventName: 'push',
    pollIntervalSeconds: 10,
    noRunGraceSeconds: 20,
    maxWaitSeconds: 60,
    fetchRuns: async () => [],
    fetchJobs: async () => [],
    sleep: async (ms) => { graceClock += ms; },
    now: () => graceClock,
  });
  assert.equal(polledNoRun.reused, false);
  assert.equal(polledNoRun.failed, false);
  assert.equal(polledNoRun.reason, 'no_ci_run_fallback');

  // 8. Repeated GitHub API errors fall back instead of skipping the product gate
  const polledApiErr = await pollCiProductGate({
    repo: 'thinksmart-systems/alan',
    targetSha: sha,
    gitRef: 'refs/heads/main',
    eventName: 'push',
    pollIntervalSeconds: 1,
    fetchRuns: async () => { throw new Error('HTTP 503'); },
    fetchJobs: async () => [],
    sleep: async () => {},
  });
  assert.equal(polledApiErr.reused, false);
  assert.equal(polledApiErr.failed, false);
  assert.equal(polledApiErr.reason, 'api_unavailable_fallback');
});

test('notarize-macos-batch.sh submits and waits all 3 artifacts in parallel, retries transient stapler exit 65, and produces valid proofs', (t) => {
  const dir = makeTempDir(t, 'alan-notary-batch-');
  const binDir = path.join(dir, 'bin');
  const outDir = path.join(dir, 'dist');
  const appBundle = path.join(dir, 'Alan.app');
  fs.mkdirSync(binDir, { recursive: true });
  fs.mkdirSync(outDir, { recursive: true });
  fs.mkdirSync(path.join(appBundle, 'Contents', 'MacOS'), { recursive: true });
  fs.mkdirSync(path.join(appBundle, 'Contents', 'Resources', 'bin'), { recursive: true });

  const cliBin = path.join(dir, 'cli-alan');
  const hostBin = path.join(dir, 'host-alan');
  const keyFile = path.join(dir, 'AuthKey.p8');
  fs.writeFileSync(cliBin, '#!/bin/sh\necho cli\n', { mode: 0o755 });
  fs.writeFileSync(hostBin, '#!/bin/sh\necho host\n', { mode: 0o755 });
  fs.writeFileSync(path.join(appBundle, 'Contents', 'MacOS', 'Alan'), '#!/bin/sh\necho gui\n', { mode: 0o755 });
  fs.writeFileSync(path.join(appBundle, 'Contents', 'Resources', 'bin', 'alan'), '#!/bin/sh\necho cli\n', { mode: 0o755 });
  fs.writeFileSync(keyFile, '-----BEGIN PRIVATE KEY-----\ntest\n-----END PRIVATE KEY-----\n', { mode: 0o600 });

  const callLog = path.join(dir, 'calls.log');
  const stapleCountFile = path.join(dir, 'staple-count');
  fs.writeFileSync(stapleCountFile, '0');

  fs.writeFileSync(
    path.join(binDir, 'codesign'),
    `#!/usr/bin/env bash
if [[ "$1" == "--verify" ]]; then
  echo "$*: valid on disk"
  echo "$*: satisfies its Designated Requirement"
else
  echo "Authority=Developer ID Application: Test Team (TEAM123456)"
fi
`,
    { mode: 0o755 },
  );
  fs.writeFileSync(
    path.join(binDir, 'ditto'),
    `#!/usr/bin/env bash
out="\${@: -1}"
mkdir -p "$(dirname "$out")"
printf 'mock-zip:%s\\n' "$*" > "$out"
`,
    { mode: 0o755 },
  );
  fs.writeFileSync(
    path.join(binDir, 'spctl'),
    `#!/usr/bin/env bash
echo "source=Notarized Developer ID"
`,
    { mode: 0o755 },
  );
  fs.writeFileSync(
    path.join(binDir, 'xcrun'),
    `#!/usr/bin/env bash
set -euo pipefail
printf 'xcrun %s\\n' "$*" >> "$MOCK_CALL_LOG"
if [[ "$1" == "notarytool" && "$2" == "submit" ]]; then
  for arg in "$@"; do
    if [[ "$arg" == "--wait" ]]; then
      echo "error: batch script must not pass --wait to submit" >&2
      exit 99
    fi
  done
  case "$3" in
    *cli.zip)  printf '{"id":"sub-cli-111","message":"Successfully uploaded file."}\\n' ;;
    *host.zip) printf '{"id":"sub-host-222","message":"Successfully uploaded file."}\\n' ;;
    *app.zip)  printf '{"id":"sub-app-333","message":"Successfully uploaded file."}\\n' ;;
    *) exit 98 ;;
  esac
  exit 0
fi
if [[ "$1" == "notarytool" && "$2" == "wait" ]]; then
  id="$3"
  status="Accepted"
  if [[ "$id" == "\${MOCK_REJECT_ID:-}" ]]; then status="Invalid"; fi
  printf '{"id":"%s","message":"Processing complete","status":"%s"}\\n' "$id" "$status"
  exit 0
fi
if [[ "$1" == "stapler" && "$2" == "staple" ]]; then
  n="$(cat "$MOCK_STAPLE_COUNT")"
  n=$((n + 1))
  printf '%s' "$n" > "$MOCK_STAPLE_COUNT"
  if [[ "$n" -le 2 ]]; then
    echo "CloudKit query failed transiently" >&2
    exit 65
  fi
  echo "The staple and validate action worked!"
  exit 0
fi
if [[ "$1" == "stapler" && "$2" == "validate" ]]; then
  echo "The validate action worked!"
  exit 0
fi
exit 97
`,
    { mode: 0o755 },
  );

  const runBatch = (extraEnv = {}) =>
    spawnSync(
      'bash',
      [
        path.join(REPO_ROOT, 'scripts', 'notarize-macos-batch.sh'),
        '--cli-binary', cliBin,
        '--cli-proof-out', path.join(outDir, 'signing-proof-aarch64-apple-darwin.txt'),
        '--cli-notary-json-out', path.join(outDir, 'notary-aarch64-apple-darwin.json'),
        '--host-binary', hostBin,
        '--host-proof-out', path.join(outDir, 'signing-proof-host-aarch64-apple-darwin.txt'),
        '--host-notary-json-out', path.join(outDir, 'notary-host-aarch64-apple-darwin.json'),
        '--app-bundle', appBundle,
        '--app-version', '0.1.16',
        '--app-bundle-version', '556',
        '--app-target', 'aarch64-apple-darwin',
        '--app-proof-out', path.join(outDir, 'signing-proof-app-aarch64-apple-darwin.txt'),
        '--app-notary-json-out', path.join(outDir, 'notary-app-aarch64-apple-darwin.json'),
        '--app-zip-out', path.join(outDir, 'Alan-0.1.16-beta.1-aarch64-apple-darwin.zip'),
        '--identity', 'Developer ID Application: Test Team (TEAM123456)',
        '--notary-key', keyFile,
        '--notary-key-id', 'KEYID123',
        '--notary-issuer', '00000000-0000-0000-0000-000000000000',
      ],
      {
        cwd: REPO_ROOT,
        env: {
          ...CLEAN_ENV,
          PATH: `${binDir}:${CLEAN_ENV.PATH}`,
          MOCK_CALL_LOG: callLog,
          MOCK_STAPLE_COUNT: stapleCountFile,
          ALAN_STAPLER_MAX_ATTEMPTS: '4',
          ALAN_STAPLER_RETRY_DELAY: '0',
          ...extraEnv,
        },
        encoding: 'utf8',
      },
    );

  // 1. Happy path with 2 transient exit-65 stapler retries before succeeding on attempt 3
  const ok = runBatch();
  assert.equal(ok.status, 0, ok.stderr);
  assert.equal(fs.readFileSync(stapleCountFile, 'utf8').trim(), '3', 'stapler must retry transient exit 65 until success');

  const log = fs.readFileSync(callLog, 'utf8');
  assert.equal((log.match(/xcrun notarytool submit .* --no-wait/g) ?? []).length, 3, 'all 3 artifacts must submit with --no-wait');
  for (const id of ['sub-cli-111', 'sub-host-222', 'sub-app-333']) {
    assert.match(log, new RegExp(`xcrun notarytool wait ${id} `), `expected notarytool wait for ${id}`);
  }

  const cliSha = createHash('sha256').update(fs.readFileSync(cliBin)).digest('hex');
  const hostSha = createHash('sha256').update(fs.readFileSync(hostBin)).digest('hex');
  const cliProof = fs.readFileSync(path.join(outDir, 'signing-proof-aarch64-apple-darwin.txt'), 'utf8');
  const hostProof = fs.readFileSync(path.join(outDir, 'signing-proof-host-aarch64-apple-darwin.txt'), 'utf8');
  const appProof = fs.readFileSync(path.join(outDir, 'signing-proof-app-aarch64-apple-darwin.txt'), 'utf8');

  assert.match(cliProof, new RegExp(`^sha256=${cliSha}$`, 'm'));
  assert.match(cliProof, /^signed=true$/m);
  assert.match(cliProof, /^notarized=true$/m);
  assert.match(cliProof, /^notary_id=sub-cli-111$/m);
  assert.match(cliProof, /^notary_status=Accepted$/m);
  assert.match(hostProof, new RegExp(`^sha256=${hostSha}$`, 'm'));
  assert.match(hostProof, /^notary_id=sub-host-222$/m);
  assert.match(appProof, /^app=Alan\.app$/m);
  assert.match(appProof, /^bundle_id=systems\.thinksmart\.alan$/m);
  assert.match(appProof, /^version=0\.1\.16$/m);
  assert.match(appProof, /^notary_id=sub-app-333$/m);
  assert.match(appProof, /source=Notarized Developer ID/);
  assert.match(appProof, /The validate action worked!/);

  assert.equal(JSON.parse(fs.readFileSync(path.join(outDir, 'notary-aarch64-apple-darwin.json'), 'utf8')).status, 'Accepted');
  assert.equal(JSON.parse(fs.readFileSync(path.join(outDir, 'notary-host-aarch64-apple-darwin.json'), 'utf8')).status, 'Accepted');
  assert.equal(JSON.parse(fs.readFileSync(path.join(outDir, 'notary-app-aarch64-apple-darwin.json'), 'utf8')).status, 'Accepted');
  assert.ok(fs.existsSync(path.join(outDir, 'Alan-0.1.16-beta.1-aarch64-apple-darwin.zip.sha256')));

  // 2. Fail closed if ANY artifact notarization returns status != Accepted
  fs.writeFileSync(stapleCountFile, '0');
  const rejected = runBatch({ MOCK_REJECT_ID: 'sub-host-222' });
  assert.notEqual(rejected.status, 0, 'rejected host notarization must fail closed');
  assert.match(rejected.stderr, /host notarization failed.*status=Invalid/);
});
