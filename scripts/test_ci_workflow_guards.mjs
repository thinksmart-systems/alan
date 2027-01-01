import { test } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { execFileSync, spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const ciWorkflowPath = path.join(repoRoot, '.github', 'workflows', 'ci.yml');
const ciText = fs.readFileSync(ciWorkflowPath, 'utf8');

const cleanEnv = Object.fromEntries(
  Object.entries(process.env).filter(([key]) => !key.startsWith('GIT_')),
);

const ALL_OUTPUT_KEYS = ['rust', 'gui', 'comp', 'ios', 'apns', 'formal', 'openspec'];
const ALL_TRUE = Object.fromEntries(ALL_OUTPUT_KEYS.map((key) => [key, 'true']));
const ALL_FALSE = Object.fromEntries(ALL_OUTPUT_KEYS.map((key) => [key, 'false']));

function getTopLevelSection(text, key) {
  const lines = text.split(/\r?\n/);
  const start = lines.findIndex((line) => line === `${key}:` || line.startsWith(`${key}: `));
  assert.notEqual(start, -1, `missing top-level section ${key}: in ci.yml`);
  const collected = [lines[start]];
  for (let i = start + 1; i < lines.length; i++) {
    const line = lines[i];
    if (line.length > 0 && !line.startsWith(' ') && !line.startsWith('#')) break;
    collected.push(line);
  }
  return collected.join('\n');
}

function parseJobs(text) {
  const lines = text.split(/\r?\n/);
  const jobsStart = lines.findIndex((line) => line === 'jobs:');
  assert.notEqual(jobsStart, -1, 'missing jobs: section in ci.yml');
  const jobs = new Map();
  let currentId = null;
  let currentLines = [];
  for (let i = jobsStart + 1; i < lines.length; i++) {
    const line = lines[i];
    if (line.length > 0 && !line.startsWith(' ') && !line.startsWith('#')) break;
    const jobMatch = /^  ([a-zA-Z0-9_-]+):\s*$/.exec(line);
    if (jobMatch) {
      if (currentId) jobs.set(currentId, currentLines.join('\n'));
      currentId = jobMatch[1];
      currentLines = [];
    } else if (currentId) {
      currentLines.push(line);
    }
  }
  if (currentId) jobs.set(currentId, currentLines.join('\n'));
  return jobs;
}

function extractSteps(jobBody) {
  const lines = jobBody.split(/\r?\n/);
  const stepsIdx = lines.findIndex((line) => /^    steps:\s*$/.test(line));
  if (stepsIdx === -1) return [];
  const stepChunks = [];
  let current = null;
  for (let i = stepsIdx + 1; i < lines.length; i++) {
    const line = lines[i];
    if (/^    [a-zA-Z0-9_-]+:/.test(line)) break;
    if (/^      -\s/.test(line)) {
      if (current) stepChunks.push(current);
      current = [line];
    } else if (current) {
      current.push(line);
    }
  }
  if (current) stepChunks.push(current);
  return stepChunks.map((chunk) => {
    const joined = chunk.join('\n');
    let name = null;
    let ifExpr = null;
    let run = null;
    for (let i = 0; i < chunk.length; i++) {
      const m = /^(?:      - |        )(name|if|run):(?:\s*(.*))?$/.exec(chunk[i]);
      if (!m) continue;
      const [, key, rawVal] = m;
      const val = (rawVal ?? '').trim();
      if (key === 'name' && name === null) {
        name = val;
      } else if (key === 'if' && ifExpr === null) {
        ifExpr = val;
      } else if (key === 'run' && run === null) {
        if (val === '|' || val === '|-' || val === '|+') {
          const bodyLines = [];
          let baseIndent = null;
          for (let j = i + 1; j < chunk.length; j++) {
            const next = chunk[j];
            if (next.trim() === '') {
              bodyLines.push('');
              continue;
            }
            const indent = /^ +/.exec(next)?.[0].length ?? 0;
            if (indent <= 8) break;
            if (baseIndent === null) baseIndent = indent;
            bodyLines.push(next.slice(Math.min(baseIndent, indent)));
          }
          run = bodyLines.join('\n').trimEnd();
        } else {
          run = val;
        }
      }
    }
    return { name, ifExpr, run, raw: joined };
  });
}

function git(root, ...args) {
  return execFileSync(
    'git',
    ['-C', root, '-c', 'core.hooksPath=/dev/null', '-c', 'commit.gpgsign=false', ...args],
    { env: cleanEnv, encoding: 'utf8' },
  ).trim();
}

function createFixtureRepo(t) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'alan-ci-guards-'));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  git(root, 'init', '-q', '-b', 'main');
  git(root, 'config', 'user.email', 'ci-test@alan.local');
  git(root, 'config', 'user.name', 'CI Guard Test');
  fs.writeFileSync(path.join(root, 'README.md'), 'init\n');
  git(root, 'add', '.');
  git(root, 'commit', '-qm', 'initial');
  return root;
}

function commitFiles(root, files, message) {
  for (const [relPath, content] of Object.entries(files)) {
    const abs = path.join(root, relPath);
    fs.mkdirSync(path.dirname(abs), { recursive: true });
    fs.writeFileSync(abs, content);
  }
  git(root, 'add', '-A');
  git(root, 'commit', '-qm', message);
  return git(root, 'rev-parse', 'HEAD');
}

const jobs = parseJobs(ciText);

function getClassifyScript() {
  const changesSteps = extractSteps(jobs.get('changes'));
  const step = changesSteps.find((s) => s.name === 'Classify changed paths');
  assert.ok(step && step.run, 'missing "Classify changed paths" step in changes job');
  return step.run;
}

function runClassify(repoRootDir, { eventName, baseSha, headSha }) {
  const outputPath = path.join(
    os.tmpdir(),
    `alan-ci-github-output-${process.pid}-${Date.now()}-${Math.random().toString(16).slice(2)}`,
  );
  const env = {
    ...cleanEnv,
    GITHUB_OUTPUT: outputPath,
  };
  if (eventName !== undefined) env.GITHUB_EVENT_NAME = eventName;
  else delete env.GITHUB_EVENT_NAME;
  if (baseSha !== undefined) env.BASE_SHA = baseSha;
  else delete env.BASE_SHA;
  if (headSha !== undefined) env.HEAD_SHA = headSha;
  else delete env.HEAD_SHA;

  try {
    const res = spawnSync('bash', ['-c', getClassifyScript()], {
      cwd: repoRootDir,
      env,
      encoding: 'utf8',
    });
    assert.equal(
      res.status,
      0,
      `classify script failed:\nstdout: ${res.stdout}\nstderr: ${res.stderr}`,
    );
    const raw = fs.readFileSync(outputPath, 'utf8').trim();
    const parsed = {};
    for (const line of raw.split(/\r?\n/).filter(Boolean)) {
      const eq = line.indexOf('=');
      assert.notEqual(eq, -1, `malformed GITHUB_OUTPUT line: ${line}`);
      parsed[line.slice(0, eq)] = line.slice(eq + 1);
    }
    return parsed;
  } finally {
    fs.rmSync(outputPath, { force: true });
  }
}

test('ci.yml triggers on push (main) and pull_request and never cancels push safety-net runs', () => {
  const onSection = getTopLevelSection(ciText, 'on');
  assert.match(onSection, /^\s+push:\s*$/m, 'missing push trigger');
  assert.match(onSection, /push:\s*\n\s+branches:\s*\[[^\]]*\bmain\b[^\]]*\]/, 'push trigger must include main');
  assert.match(onSection, /^\s+pull_request:\s*$/m, 'missing pull_request trigger');
  assert.match(
    onSection,
    /pull_request:\s*\n\s+branches:\s*\[[^\]]*\bmain\b[^\]]*\]/,
    'pull_request trigger must include main',
  );

  const concurrencySection = getTopLevelSection(ciText, 'concurrency');
  assert.match(
    concurrencySection,
    /cancel-in-progress:\s*\$\{\{\s*github\.event_name == 'pull_request'\s*\}\}/,
    'push runs must not be cancelled in progress',
  );
  assert.match(
    concurrencySection,
    /github\.event\.pull_request\.number\s*\|\|\s*github\.run_id/,
    'push runs must isolate concurrency group by github.run_id',
  );
});

test('ci.yml preserves required check job names, matrix, and full-history checkouts', () => {
  const requiredQuality = jobs.get('required-quality');
  assert.ok(requiredQuality, 'missing required-quality job');
  assert.match(requiredQuality, /^    name:\s*Repository Quality Gate\s*$/m);
  assert.match(requiredQuality, /^    if:\s*always\(\)\s*$/m);

  const openspecJob = jobs.get('openspec');
  assert.ok(openspecJob, 'missing openspec job');
  assert.match(openspecJob, /^    name:\s*OpenSpec Current Surfaces\s*$/m);

  const testJob = jobs.get('test');
  assert.ok(testJob, 'missing test job');
  assert.match(testJob, /^    name:\s*Test Suite\s*$/m);
  assert.match(testJob, /^        os:\s*\[ubuntu-latest\]\s*$/m);

  const goldenE2e = jobs.get('golden-e2e');
  assert.ok(goldenE2e, 'missing golden-e2e job');
  assert.match(goldenE2e, /node scripts\/run-golden-e2e\.mjs/, 'golden-e2e must invoke scripts/run-golden-e2e.mjs');
  assert.match(goldenE2e, /bash scripts\/repo-worker\/run_smoke\.sh --mode ci/, 'golden-e2e must retain repo-worker smoke check');
  assert.equal(jobs.has('harness-autonomy'), false, 'retired harness-autonomy job must be removed');
  assert.equal(jobs.has('self-eval'), false, 'retired self-eval job must be removed');

  for (const jobId of ['changes', 'quality']) {
    const body = jobs.get(jobId);
    assert.ok(body, `missing ${jobId} job`);
    assert.match(body, /fetch-depth:\s*0/, `${jobId} job must use fetch-depth: 0 for multi-commit ranges`);
  }
});

test('ci.yml enforces zero-work guards on every Rust test execution path', () => {
  const envSection = getTopLevelSection(ciText, 'env');
  assert.match(envSection, /^\s+NEXTEST_NO_TESTS:\s*fail\s*$/m, 'workflow env must set NEXTEST_NO_TESTS: fail');

  let nextestSteps = 0;
  let cargoTestSteps = 0;

  for (const [jobId, body] of jobs.entries()) {
    for (const step of extractSteps(body)) {
      if (!step.run) continue;
      for (const line of step.run.split(/\r?\n/)) {
        const trimmed = line.trim();
        if (trimmed.startsWith('#')) continue;
        if (/(?:^|[;&|]\s*)cargo\s+nextest\s+run\b/.test(trimmed)) {
          nextestSteps++;
          assert.match(
            trimmed,
            /--no-tests=fail\b/,
            `${jobId} -> ${step.name}: every cargo nextest run must pass --no-tests=fail`,
          );
        }
        if (/(?:^|[;&|]\s*)cargo\s+test\b/.test(trimmed)) {
          cargoTestSteps++;
          assert.match(
            trimmed,
            /2>&1\s*\|\s*tee\s+"\$log"/,
            `${jobId} -> ${step.name}: every cargo test invocation must stream into "$log"`,
          );
          assert.match(
            step.run,
            /\bset\s+-euo\s+pipefail\b/,
            `${jobId} -> ${step.name}: cargo test guard must enable pipefail`,
          );
          assert.match(
            step.run,
            /test result:.*passed;.*if\s*\(\s*n\s*<\s*1\s*\).*process\.exit\(1\)/,
            `${jobId} -> ${step.name}: cargo test must fail closed when 0 tests execute`,
          );
        }
      }
    }
  }

  assert.ok(nextestSteps >= 2, `expected >= 2 guarded cargo nextest run steps, found ${nextestSteps}`);
  assert.ok(cargoTestSteps >= 7, `expected >= 7 guarded cargo test steps, found ${cargoTestSteps}`);

  const testSteps = extractSteps(jobs.get('test'));
  const skipStep = testSteps.find((s) => s.ifExpr?.includes("needs.changes.outputs.rust != 'true'"));
  assert.ok(skipStep && skipStep.run, 'missing non-Rust skip step in test job');
  assert.match(
    skipStep.run,
    /needs\.changes\.outputs\.rust.*!=\s*"false"/,
    'test skip step must fail closed if changes.outputs.rust is neither true nor false',
  );

  const coverageSteps = extractSteps(jobs.get('coverage'));
  const covStep = coverageSteps.find((s) => s.name === 'Generate coverage report');
  assert.ok(covStep && covStep.run, 'missing Generate coverage report step');
  assert.match(covStep.run, /\[\[\s*!\s*-s\s+lcov\.info\s*\]\]/, 'coverage step must fail closed on empty lcov.info');
});

test('extracted cargo test zero-work guard blocks zero-test logs and accepts real test output', (t) => {
  const testSteps = extractSteps(jobs.get('test'));
  const lockStep = testSteps.find((s) => s.name === 'Run mount-table lock discipline tests');
  assert.ok(lockStep && lockStep.run, 'missing lock discipline test step');
  const scriptMatch = /node --input-type=module -e '([^']+)' "\$log"/.exec(lockStep.run);
  assert.ok(scriptMatch, 'could not extract node zero-work guard script from ci.yml');
  const guardCode = scriptMatch[1];

  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'alan-zwg-'));
  t.after(() => fs.rmSync(tmpDir, { recursive: true, force: true }));

  const runGuard = (content) => {
    const logFile = path.join(tmpDir, `log-${Math.random().toString(16).slice(2)}.txt`);
    fs.writeFileSync(logFile, content, 'utf8');
    return spawnSync(process.execPath, ['--input-type=module', '-e', guardCode, logFile], {
      encoding: 'utf8',
    });
  };

  for (const [label, zeroLog] of [
    ['filtered out zero tests', 'running 0 tests\n\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 5 filtered out; finished in 0.00s\n'],
    ['all ignored zero executed', 'running 3 tests\ntest a ... ignored\n\ntest result: ok. 0 passed; 0 failed; 3 ignored; 0 measured; 0 filtered out; finished in 0.00s\n'],
    ['empty output', ''],
  ]) {
    const blocked = runGuard(zeroLog);
    assert.notEqual(blocked.status, 0, `${label} must fail closed`);
    assert.match(blocked.stderr, /zero-work guard/, `${label} must report zero-work guard`);
  }

  for (const [label, passLog] of [
    [
      'unit tests + zero doc-tests with ANSI colors',
      'running 2 tests\ntest a ... ok\ntest b ... ok\n\ntest result: \x1b[32mok\x1b[0m. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out\n\nDoc-tests\nrunning 0 tests\ntest result: ok. 0 passed; 0 failed; 0 ignored\n',
    ],
    [
      'nocapture partial line before summary',
      'task-id=1test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out\n',
    ],
  ]) {
    const passed = runGuard(passLog);
    assert.equal(passed.status, 0, `${label} must pass: ${passed.stderr}`);
  }
});

test('Classify changed paths handles single-commit and multi-commit linear push ranges accurately', (t) => {
  const repo = createFixtureRepo(t);
  const c0 = git(repo, 'rev-parse', 'HEAD');

  const cDocs = commitFiles(repo, { 'docs/notes.md': 'hello\n' }, 'docs only');
  assert.deepEqual(
    runClassify(repo, { eventName: 'push', baseSha: c0, headSha: cDocs }),
    ALL_FALSE,
  );

  const cSpec = commitFiles(repo, { 'openspec/specs/sample/spec.md': '# spec\n' }, 'openspec only');
  assert.deepEqual(runClassify(repo, { eventName: 'push', baseSha: cDocs, headSha: cSpec }), {
    ...ALL_FALSE,
    openspec: 'true',
  });

  const cHook = commitFiles(repo, { '.githooks/pre-push': '#!/usr/bin/env bash\n' }, 'hook change');
  assert.deepEqual(runClassify(repo, { eventName: 'push', baseSha: cSpec, headSha: cHook }), {
    ...ALL_FALSE,
    rust: 'true',
  });

  // Simulate a 3-commit linear fast-forward Merge Queue batch where earlier commits touch
  // Rust and GUI, while the tip commit touches only docs.
  const mqBase = cHook;
  commitFiles(repo, { 'crates/cli/src/main.rs': 'fn main() {}\n' }, 'mq commit 1: rust');
  commitFiles(repo, { 'apps/alan-gui/src/app.rs': 'pub fn app() {}\n' }, 'mq commit 2: gui');
  const mqTip = commitFiles(repo, { 'docs/changelog.md': 'notes\n' }, 'mq commit 3: docs tip');
  assert.deepEqual(runClassify(repo, { eventName: 'push', baseSha: mqBase, headSha: mqTip }), {
    ...ALL_FALSE,
    rust: 'true',
    gui: 'true',
  });

  // Shared protocol crate + openspec in one multi-commit push fans out to rust, gui, comp, ios, openspec.
  commitFiles(repo, { 'crates/ap/src/lib.rs': 'pub fn ap() {}\n' }, 'mq commit 4: shared ap');
  const mqTip2 = commitFiles(repo, { 'openspec/changes/x/tasks.md': '- [x] done\n' }, 'mq commit 5: openspec');
  assert.deepEqual(runClassify(repo, { eventName: 'push', baseSha: mqTip, headSha: mqTip2 }), {
    ...ALL_FALSE,
    rust: 'true',
    gui: 'true',
    comp: 'true',
    ios: 'true',
    openspec: 'true',
  });

  // Renaming a shared Rust file to docs/ must still trigger rust, gui, comp, and ios (--no-renames).
  git(repo, 'mv', 'crates/ap/src/lib.rs', 'docs/moved_ap.md');
  git(repo, 'commit', '-qm', 'rename ap out to docs');
  const mqRenamed = git(repo, 'rev-parse', 'HEAD');
  assert.deepEqual(runClassify(repo, { eventName: 'push', baseSha: mqTip2, headSha: mqRenamed }), {
    ...ALL_FALSE,
    rust: 'true',
    gui: 'true',
    comp: 'true',
    ios: 'true',
  });

  // Standalone alan-comp change triggers comp only; shared crates/sysfs triggers rust and comp.
  const cComp = commitFiles(repo, { 'apps/alan-comp/src/main.rs': 'fn main() {}\n' }, 'comp only');
  assert.deepEqual(runClassify(repo, { eventName: 'push', baseSha: mqRenamed, headSha: cComp }), {
    ...ALL_FALSE,
    comp: 'true',
  });
  const cSysfs = commitFiles(repo, { 'crates/sysfs/src/lib.rs': 'pub fn sysfs() {}\n' }, 'sysfs shared');
  assert.deepEqual(runClassify(repo, { eventName: 'push', baseSha: cComp, headSha: cSysfs }), {
    ...ALL_FALSE,
    rust: 'true',
    comp: 'true',
  });
});

test('Classify changed paths fails closed when push base SHA is missing, zeroed, invalid, equal, non-linear, or empty diff', (t) => {
  const repo = createFixtureRepo(t);
  const c0 = git(repo, 'rev-parse', 'HEAD');
  const c1 = commitFiles(repo, { 'docs/only.md': 'doc\n' }, 'doc commit');

  assert.deepEqual(runClassify(repo, { eventName: 'push', baseSha: undefined, headSha: c1 }), ALL_TRUE);
  assert.deepEqual(runClassify(repo, { eventName: 'push', baseSha: '', headSha: c1 }), ALL_TRUE);
  assert.deepEqual(
    runClassify(repo, {
      eventName: 'push',
      baseSha: '0000000000000000000000000000000000000000',
      headSha: c1,
    }),
    ALL_TRUE,
  );
  assert.deepEqual(
    runClassify(repo, {
      eventName: 'push',
      baseSha: 'deadbeefdeadbeefdeadbeefdeadbeefdeadbeef',
      headSha: c1,
    }),
    ALL_TRUE,
  );
  assert.deepEqual(runClassify(repo, { eventName: 'push', baseSha: c1, headSha: c1 }), ALL_TRUE);
  assert.deepEqual(runClassify(repo, { eventName: 'push', baseSha: c0, headSha: '' }), ALL_TRUE);
  assert.deepEqual(runClassify(repo, { eventName: 'workflow_dispatch', baseSha: c0, headSha: c1 }), ALL_TRUE);

  // Divergent branch (non-fast-forward / non-ancestor before SHA) must fail closed.
  git(repo, 'checkout', '-qb', 'other', c0);
  const cDiverged = commitFiles(repo, { 'docs/diverged.md': 'diverged\n' }, 'diverged');
  assert.deepEqual(
    runClassify(repo, { eventName: 'push', baseSha: c1, headSha: cDiverged }),
    ALL_TRUE,
  );

  // Empty push commit (--allow-empty) must fail closed rather than skipping all checks.
  git(repo, 'checkout', '-q', 'main');
  git(repo, 'commit', '--allow-empty', '-qm', 'empty trigger');
  const cEmpty = git(repo, 'rev-parse', 'HEAD');
  assert.deepEqual(runClassify(repo, { eventName: 'push', baseSha: c1, headSha: cEmpty }), ALL_TRUE);
});

test('Classify changed paths preserves pull_request three-dot diff isolation and fail-closed base checks', (t) => {
  const repo = createFixtureRepo(t);
  const c0 = git(repo, 'rev-parse', 'HEAD');

  // External contributor branches off c0 with a docs-only change while main advances with Rust code.
  git(repo, 'checkout', '-qb', 'contrib-pr', c0);
  const prHead = commitFiles(repo, { 'docs/contributor.md': 'pr docs\n' }, 'contrib docs');

  git(repo, 'checkout', '-q', 'main');
  const mainHead = commitFiles(repo, { 'crates/kernel/src/lib.rs': 'pub fn k() {}\n' }, 'main rust');

  assert.deepEqual(
    runClassify(repo, { eventName: 'pull_request', baseSha: mainHead, headSha: prHead }),
    ALL_FALSE,
  );

  // Missing/zeroed PR base SHA still fails closed.
  assert.deepEqual(
    runClassify(repo, {
      eventName: 'pull_request',
      baseSha: '0000000000000000000000000000000000000000',
      headSha: prHead,
    }),
    ALL_TRUE,
  );
});

test('Repository Quality Gate jq expression enforces strict boolean change outputs and required jobs', () => {
  const reqSteps = extractSteps(jobs.get('required-quality'));
  const gateStep = reqSteps.find((s) => s.name === 'Require verification and the applicable release builds');
  assert.ok(gateStep && gateStep.run, 'missing gate step in required-quality');
  const jqMatch = /jq -e '([\s\S]+?)' <<< "\$RESULTS"/.exec(gateStep.run);
  assert.ok(jqMatch, 'could not extract jq expression from required-quality');
  const jqExpr = jqMatch[1];

  const evalGate = (needsPayload) =>
    spawnSync('jq', ['-e', jqExpr], {
      input: JSON.stringify(needsPayload),
      encoding: 'utf8',
    });

  const makePayload = (outputs, overrides = {}) => ({
    changes: { result: 'success', outputs },
    quality: { result: 'skipped' },
    'rust-quality-macos': { result: 'skipped' },
    test: { result: 'success' },
    'golden-e2e': { result: 'skipped' },
    product: { result: 'skipped' },
    'alan-gui-linux': { result: 'skipped' },
    'alan-comp-linux': { result: 'skipped' },
    'apns-wake-bridge': { result: 'skipped' },
    'formal-check': { result: 'skipped' },
    openspec: { result: 'skipped' },
    build: { result: 'skipped' },
    ...overrides,
  });

  // Valid docs-only pass
  assert.equal(evalGate(makePayload(ALL_FALSE)).status, 0);

  // Valid Rust change pass
  assert.equal(
    evalGate(
      makePayload(
        { ...ALL_FALSE, rust: 'true' },
        {
          quality: { result: 'success' },
          'rust-quality-macos': { result: 'success' },
          'golden-e2e': { result: 'success' },
          product: { result: 'success' },
          openspec: { result: 'success' },
          build: { result: 'success' },
        },
      ),
    ).status,
    0,
  );

  // Missing / empty rust output must FAIL CLOSED instead of silently treating skipped jobs as OK
  assert.notEqual(evalGate(makePayload({ ...ALL_FALSE, rust: '' })).status, 0);
  assert.notEqual(evalGate(makePayload({ ...ALL_FALSE, rust: null })).status, 0);

  // Active Rust job skipped or test failed must fail closed
  assert.notEqual(
    evalGate(
      makePayload(
        { ...ALL_FALSE, rust: 'true' },
        {
          quality: { result: 'skipped' },
          'rust-quality-macos': { result: 'success' },
          'golden-e2e': { result: 'success' },
          product: { result: 'success' },
          openspec: { result: 'success' },
          build: { result: 'success' },
        },
      ),
    ).status,
    0,
  );
  assert.notEqual(
    evalGate(
      makePayload(
        { ...ALL_FALSE, rust: 'true' },
        {
          quality: { result: 'success' },
          'rust-quality-macos': { result: 'success' },
          'golden-e2e': { result: 'skipped' },
          product: { result: 'success' },
          openspec: { result: 'success' },
          build: { result: 'success' },
        },
      ),
    ).status,
    0,
  );
  assert.notEqual(evalGate(makePayload(ALL_FALSE, { test: { result: 'failure' } })).status, 0);

  // Active comp-only change requires quality + alan-comp-linux and fails closed if alan-comp-linux skips.
  assert.equal(
    evalGate(
      makePayload(
        { ...ALL_FALSE, comp: 'true' },
        {
          quality: { result: 'success' },
          'alan-comp-linux': { result: 'success' },
        },
      ),
    ).status,
    0,
  );
  assert.notEqual(
    evalGate(
      makePayload(
        { ...ALL_FALSE, comp: 'true' },
        {
          quality: { result: 'success' },
          'alan-comp-linux': { result: 'skipped' },
        },
      ),
    ).status,
    0,
  );
});

test('Linux qualification requires a passing process and actual tests in one binary', () => {
  const check = (output, code = 0) => spawnSync(
    path.join(repoRoot, 'scripts/require-linux-tests.sh'),
    ['bash', '-c', 'cat; exit "$1"', 'fixture', String(code)],
    { input: output, encoding: 'utf8' },
  );
  const passed = 'test result: ok. 1 passed; 0 failed; 0 ignored; 5 filtered out\n';
  assert.equal(check(passed).status, 0);
  assert.equal(check('test result: ok. 4 passed; 0 failed; 1 ignored;\n').status, 0);
  assert.notEqual(check('test result: ok. 0 passed; 0 failed; 1 ignored;\n').status, 0);
  assert.notEqual(check('test result: ok. 0 passed; 0 failed; 0 ignored;\n').status, 0);
  assert.notEqual(check('').status, 0);
  assert.notEqual(check(passed + passed).status, 0);
  assert.notEqual(check(passed, 1).status, 0);
});

test('Guest inputs bind each release target to the checked out revision and pinned toolchain', (t) => {
  const root = createFixtureRepo(t);
  const revision = git(root, 'rev-parse', 'HEAD');
  const write = (name, data) => fs.writeFileSync(path.join(root, name), data);
  const files = ['revision', 'alan-guest-mount', 'busybox', 'alan-rust.tgz'];
  write('rust-toolchain.toml', '[toolchain]\nchannel = "1.2.3"\n');
  for (const name of files) write(name, name);
  const seal = (arch, sha = revision, rust = '1.2.3') => {
    write('revision', `${sha}\n${arch}\n${rust}\n`);
    write('SHA256SUMS', execFileSync('shasum', ['-a', '256', ...files], { cwd: root }));
  };
  const verify = (target, accepted) => {
    const result = spawnSync(path.join(repoRoot, 'scripts', 'verify-guest-inputs.sh'), [root, target], {
      cwd: root, env: cleanEnv, encoding: 'utf8',
    });
    assert.equal(result.status === 0, accepted, result.stderr);
    if (!accepted) assert.doesNotMatch(result.stdout, /ALAN_/);
    return result.stdout;
  };
  const linux = 'x86_64-unknown-linux-gnu';
  seal('x86_64');
  assert.match(verify(linux, true), /ALAN_GUEST_RUST_SHA256=[a-f0-9]{64}/);
  verify('aarch64-unknown-linux-gnu', false);
  verify('x86_64-apple-darwin', false);
  seal('aarch64');
  assert.match(verify('aarch64-unknown-linux-gnu', true), /ALAN_GUEST_BUSYBOX=/);
  const mac = verify('aarch64-apple-darwin', true);
  assert.match(mac, /ALAN_REQUIRE_GUEST=1\nALAN_GUEST_MOUNT=/);
  assert.doesNotMatch(mac, /BUSYBOX|RUST_SHA256/);
  seal('x86_64', revision, '1.0.0');
  verify(linux, false);
  seal('x86_64', 'wrong-revision');
  verify(linux, false);
  seal('x86_64');
  write('alan-rust.tgz', 'corrupt');
  verify(linux, false);
  seal('x86_64');
  fs.unlinkSync(path.join(root, 'busybox'));
  verify(linux, false);
});
