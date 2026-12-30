import { test } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import http from 'node:http';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { execFileSync, spawn, spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import {
  DEFAULT_DIFF_CONTEXT_LINES,
  DEFAULT_FLAGSHIP_REVIEWERS,
  DEFAULT_LLMFS_MAX_TOKENS,
  MAX_REVIEW_ROUNDS,
  SCHEMA_VERSION,
  VALID_ISOLATION_BACKENDS,
  buildBlindReviewPrompt,
  buildIsolatedRunnerPlan,
  buildLlmFsReviewDoc,
  invokeLlmFsReview,
  loadFlagshipAllowlist,
  parseRunnerCommand,
  parseRunnerVerdict,
  resolveBlindReviewApSocketPath,
  resolveLlmFsModelId,
  resolveLlmFsReasoningEffort,
  resolveModelFamily,
  runBlindReview,
  runBlindReviewAsync,
  selectFlagshipReviewer,
  validateReviewerPolicy,
  verifyBlindReviewReceipt,
} from './blind-review.mjs';

const SCRIPT_PATH = fileURLToPath(new URL('./blind-review.mjs', import.meta.url));
const CLEAN_ENV = Object.fromEntries(
  Object.entries(process.env).filter(
    ([key]) => !key.startsWith('GIT_') && !key.startsWith('ALAN_BLIND_REVIEW_'),
  ),
);

function git(repo, ...args) {
  return execFileSync(
    'git',
    ['-C', repo, '-c', 'core.hooksPath=/dev/null', '-c', 'commit.gpgsign=false', ...args],
    { env: CLEAN_ENV, encoding: 'utf8' },
  ).trim();
}

function createTempRepo(t) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'alan-blind-review-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  git(dir, 'init', '-q', '-b', 'main');
  git(dir, 'config', 'user.email', 'test@alan.local');
  git(dir, 'config', 'user.name', 'Test Builder');
  fs.writeFileSync(path.join(dir, 'lib.mjs'), 'export function add(a, b) {\n  return a + b;\n}\n');
  git(dir, 'add', '.');
  git(dir, 'commit', '-qm', 'initial commit');
  const baseSha = git(dir, 'rev-parse', 'HEAD');

  git(dir, 'checkout', '-qb', 'feat/change');
  fs.writeFileSync(
    path.join(dir, 'lib.mjs'),
    'export function add(a, b) {\n  return Number(a) + Number(b);\n}\n',
  );
  git(dir, 'add', '.');
  git(dir, 'commit', '-qm', 'feat: coerce numeric inputs in add');
  const headSha = git(dir, 'rev-parse', 'HEAD');

  return { dir, baseSha, headSha };
}

function runCli(args, { env = CLEAN_ENV, cwd = process.cwd() } = {}) {
  return spawnSync(process.execPath, [SCRIPT_PATH, ...args], {
    env,
    cwd,
    encoding: 'utf8',
  });
}

function createTempDir(t, prefix) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), prefix));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  return dir;
}

function writeStubRunner(t, name, source) {
  const runnerDir = createTempDir(t, 'alan-blind-runner-');
  const runnerPath = path.join(runnerDir, name);
  fs.writeFileSync(runnerPath, source, { encoding: 'utf8', mode: 0o755 });
  return {
    runnerDir,
    runnerPath,
    command: `${JSON.stringify(process.execPath)} ${JSON.stringify(runnerPath)}`,
  };
}

// --- Policy, family resolution, allowlist & auto-selection ---

test('resolveModelFamily maps flagship, fast, and provider-prefixed IDs and fails closed on conflicts', () => {
  assert.equal(resolveModelFamily('gpt-6.3-astra'), 'openai');
  assert.equal(resolveModelFamily('gpt-6.2-sol'), 'openai');
  assert.equal(resolveModelFamily('gpt-5.4'), 'openai');
  assert.equal(resolveModelFamily('gpt-5.3-codex'), 'openai');
  assert.equal(resolveModelFamily('gpt-5-mini'), 'openai');
  assert.equal(resolveModelFamily('o4-mini'), 'openai');
  assert.equal(resolveModelFamily('openrouter/openai/gpt-6.3-astra'), 'openai');

  assert.equal(resolveModelFamily('gemini-4-neon'), 'gemini');
  assert.equal(resolveModelFamily('gemini-3.8-flash'), 'gemini');
  assert.equal(resolveModelFamily('gemini-3.1-pro'), 'gemini');
  assert.equal(resolveModelFamily('gemini-2.5-flash'), 'gemini');
  assert.equal(resolveModelFamily('vertex/gemini-4-neon'), 'gemini');

  assert.equal(resolveModelFamily('claude-opus-4-6'), 'anthropic');
  assert.equal(resolveModelFamily('claude-haiku-4-5'), 'anthropic');
  assert.equal(resolveModelFamily('anthropic/claude-opus-4-6'), 'anthropic');

  assert.equal(resolveModelFamily('deepseek/deepseek-v4-pro'), 'deepseek');
  assert.equal(resolveModelFamily('deepseek/deepseek-v4.1-flash'), 'deepseek');
  assert.equal(resolveModelFamily('deepseek-r1'), 'deepseek');
  assert.equal(resolveModelFamily('unknown-custom-model'), null);
  assert.equal(resolveModelFamily(''), null);
  // Contradictory provider prefix vs model basename must fail closed.
  assert.equal(resolveModelFamily('anthropic/gpt-5.4'), null);
  assert.equal(resolveModelFamily('openai/gemini-3.1-pro'), null);
});

test('validateReviewerPolicy rejects same-family review across all families', () => {
  const pairs = [
    ['gpt-6.2-sol', 'gpt-6.3-astra'],
    ['gpt-5.3-codex', 'gpt-5.4'],
    ['gpt-5-mini', 'gpt-5.4'],
    ['gemini-3.8-flash', 'gemini-4-neon'],
    ['gemini-2.5-flash', 'gemini-3.1-pro'],
    ['gemini-3.1-pro', 'gemini-2.5-pro'],
    ['claude-haiku-4-5', 'claude-opus-4-6'],
    ['claude-sonnet-4-6', 'claude-opus-4-6'],
  ];
  for (const [builderModel, reviewerModel] of pairs) {
    const result = validateReviewerPolicy({ builderModel, reviewerModel });
    assert.equal(result.ok, false, `expected same-family rejection for ${builderModel} -> ${reviewerModel}`);
    assert.ok(
      result.errors.some((e) => e.includes('same-family review forbidden')),
      `missing same-family error for ${builderModel} -> ${reviewerModel}: ${result.errors}`,
    );
  }
});

test('validateReviewerPolicy rejects non-flagship and builder-only reviewers (no downgrade)', () => {
  const pairs = [
    ['gemini-4-neon', 'gpt-6.2-sol'],
    ['gpt-6.3-astra', 'gemini-3.8-flash'],
    ['gpt-6.3-astra', 'deepseek/deepseek-v4-pro'],
    ['gpt-6.3-astra', 'deepseek/deepseek-v4.1-flash'],
    ['gemini-3.1-pro', 'gpt-5-mini'],
    ['gemini-2.5-flash', 'gpt-5-mini'],
    ['gpt-5.4', 'gemini-2.5-flash'],
    ['gpt-5.4', 'claude-haiku-4-5'],
    ['gemini-3.1-pro', 'gpt-5.3-codex-spark'],
    ['claude-opus-4-6', 'o4-mini'],
  ];
  for (const [builderModel, reviewerModel] of pairs) {
    const result = validateReviewerPolicy({ builderModel, reviewerModel });
    assert.equal(result.ok, false, `expected non-flagship rejection for ${builderModel} -> ${reviewerModel}`);
    assert.equal(result.reviewer_flagship, false);
    assert.ok(
      result.errors.some((e) => e.includes('not in the flagship reviewer allowlist')),
      `missing allowlist error for ${reviewerModel}: ${result.errors}`,
    );
  }
});

test('validateReviewerPolicy accepts lightweight/fast builders reviewed by a heterogeneous flagship', () => {
  const pairs = [
    ['deepseek/deepseek-v4.1-flash', 'gpt-6.3-astra', 'deepseek', 'openai'],
    ['deepseek/deepseek-v4.1-flash', 'gemini-4-neon', 'deepseek', 'gemini'],
    ['gpt-6.2-sol', 'gemini-4-neon', 'openai', 'gemini'],
    ['gemini-3.8-flash', 'gpt-6.3-astra', 'gemini', 'openai'],
    ['gemini-2.5-flash', 'gpt-5.4', 'gemini', 'openai'],
    ['gpt-5-mini', 'gemini-3.1-pro', 'openai', 'gemini'],
    ['claude-haiku-4-5', 'gpt-5.4', 'anthropic', 'openai'],
    ['gemini-3.1-pro', 'openai/gpt-6.3-astra', 'gemini', 'openai'],
  ];
  for (const [builderModel, reviewerModel, expectedBuilderFamily, expectedReviewerFamily] of pairs) {
    const result = validateReviewerPolicy({ builderModel, reviewerModel });
    assert.equal(result.ok, true, `expected acceptance for ${builderModel} -> ${reviewerModel}: ${result.errors}`);
    assert.equal(result.builder_family, expectedBuilderFamily);
    assert.equal(result.reviewer_family, expectedReviewerFamily);
    assert.equal(result.reviewer_flagship, true);
  }
});

test('selectFlagshipReviewer auto-selects an eligible calibrated heterogeneous flagship reviewer', () => {
  assert.ok(DEFAULT_FLAGSHIP_REVIEWERS.length >= 3);

  const forDeepseek = selectFlagshipReviewer({ builderModel: 'deepseek/deepseek-v4.1-flash' });
  assert.equal(forDeepseek.family, 'openai');
  assert.equal(forDeepseek.id, 'gpt-6.3-astra');

  const forGemini = selectFlagshipReviewer({ builderModel: 'gemini-4-neon' });
  assert.equal(forGemini.family, 'openai');
  assert.equal(forGemini.id, 'gpt-6.3-astra');

  const forOpenAi = selectFlagshipReviewer({ builderModel: 'gpt-6.3-astra' });
  assert.equal(forOpenAi.family, 'gemini');
  assert.equal(forOpenAi.id, 'gemini-4-neon');

  const forFastOpenAi = selectFlagshipReviewer({ builderModel: 'gpt-6.2-sol' });
  assert.equal(forFastOpenAi.family, 'gemini');
  assert.equal(forFastOpenAi.id, 'gemini-4-neon');

  const forAnthropic = selectFlagshipReviewer({ builderModel: 'claude-opus-4-6' });
  assert.equal(forAnthropic.family, 'openai');
  assert.equal(forAnthropic.id, 'gpt-6.3-astra');

  const preferredClaude = selectFlagshipReviewer({
    builderModel: 'gpt-6.3-astra',
    preferredFamily: 'anthropic',
  });
  assert.equal(preferredClaude.family, 'anthropic');

  assert.throws(
    () => selectFlagshipReviewer({ builderModel: 'gpt-6.3-astra', preferredFamily: 'openai' }),
    /matches builder family/,
  );
  assert.throws(
    () => selectFlagshipReviewer({ builderModel: 'mystery-local-model' }),
    /unknown builder model family/,
  );
});

test('allowlist is extensible via config file and env var and fails closed on invalid config', (t) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'alan-allowlist-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const configPath = path.join(dir, 'allowlist.json');
  fs.writeFileSync(
    configPath,
    JSON.stringify({
      reviewers: [{ id: 'acme-frontier-1', family: 'acme', runnerHint: 'acme-cli' }],
    }),
  );

  const extended = loadFlagshipAllowlist({ configPath, env: {} });
  assert.equal(resolveModelFamily('acme-frontier-1', extended), 'acme');
  const policy = validateReviewerPolicy({
    builderModel: 'gemini-3.1-pro',
    reviewerModel: 'acme-frontier-1',
    allowlist: extended,
  });
  assert.equal(policy.ok, true);
  assert.equal(policy.reviewer_flagship, true);

  const replaced = loadFlagshipAllowlist({
    env: {
      ALAN_BLIND_REVIEW_ALLOWLIST: JSON.stringify({
        mode: 'replace',
        reviewers: [{ id: 'claude-opus-4-6', family: 'anthropic' }],
      }),
    },
  });
  assert.equal(replaced.length, 1);
  assert.equal(
    validateReviewerPolicy({
      builderModel: 'gemini-3.1-pro',
      reviewerModel: 'gpt-5.4',
      allowlist: replaced,
    }).ok,
    false,
  );

  assert.throws(
    () => loadFlagshipAllowlist({ env: { ALAN_BLIND_REVIEW_ALLOWLIST: '{not-json' } }),
    /failed to parse ALAN_BLIND_REVIEW_ALLOWLIST/,
  );
});

// --- Prompt isolation & parser ---

test('buildBlindReviewPrompt enforces :ro diff-only context and rejects builder chat history', () => {
  const prompt = buildBlindReviewPrompt({
    diff: 'diff --git a/a.rs b/a.rs\n+let x = 1;\n',
    goal: 'Fix mount boundary parsing',
    journeys: ['J2', 'J5'],
  });
  assert.match(prompt, /:ro/);
  assert.match(prompt, /Builder conversation history is withheld/);
  assert.match(prompt, /do NOT downgrade confirmed correctness, safety, or panic defects/i);
  assert.match(prompt, /Reproducible bugs/);
  assert.match(prompt, /Hard-invariant/);
  assert.match(prompt, /J2 \(OS sandbox & mount confinement/);
  assert.match(prompt, /J5 \(Quartermaster/);
  assert.doesNotMatch(prompt, /- J1 \(Terminal boot/);

  assert.throws(
    () =>
      buildBlindReviewPrompt({
        diff: '+x',
        builderChatHistory: [{ role: 'user', content: 'secret builder chat' }],
      }),
    /must never be passed/,
  );
  assert.throws(
    () => buildBlindReviewPrompt({ diff: '+x', messages: ['chat'] }),
    /must never be passed/,
  );
  assert.throws(() => buildBlindReviewPrompt({ diff: '   ' }), /non-empty unified diff/);
  assert.throws(() => buildBlindReviewPrompt({ diff: '+x', journeys: ['J99'] }), /unknown Golden User Journey/);
  assert.throws(() => buildBlindReviewPrompt({ diff: '+x', maxRounds: 3 }), /between 1 and 2/);
});

test('parseRunnerVerdict parses raw JSON and fenced markdown JSON and fails closed on garbage', () => {
  const direct = parseRunnerVerdict('{"decision":"approve","summary":"clean","findings":[]}');
  assert.equal(direct.decision, 'approve');
  assert.deepEqual(direct.findings, []);

  const fenced = parseRunnerVerdict(
    'Analysis complete.\n```json\n{"decision":"reject","summary":"bug","findings":[{"id":"F1","severity":"blocker","description":"crash"}]}\n```\n',
  );
  assert.equal(fenced.decision, 'reject');
  assert.equal(fenced.findings.length, 1);

  assert.throws(() => parseRunnerVerdict('looks good to me!'), /valid JSON verdict/);
  assert.throws(() => parseRunnerVerdict('{"decision":"maybe"}'), /must be "approve" or "reject"/);
});

// --- End-to-end CLI tests against real temp git repos + stub runners ---

test('CLI check-policy accepts valid heterogeneous flagship and fails closed on same-family or non-flagship', () => {
  const ok = runCli([
    'check-policy',
    '--builder-model',
    'gemini-3.1-pro',
    '--reviewer-model',
    'gpt-5.4',
  ]);
  assert.equal(ok.status, 0, ok.stdout + ok.stderr);
  const okPayload = JSON.parse(ok.stdout);
  assert.equal(okPayload.ok, true);
  assert.equal(okPayload.builder_family, 'gemini');
  assert.equal(okPayload.reviewer_family, 'openai');
  assert.equal(okPayload.reviewer_flagship, true);

  const sameFamily = runCli([
    'check-policy',
    '--builder-model',
    'gpt-5.3-codex',
    '--reviewer-model',
    'gpt-5.4',
  ]);
  assert.equal(sameFamily.status, 1);
  assert.equal(JSON.parse(sameFamily.stdout).ok, false);

  const downgraded = runCli([
    'check-policy',
    '--builder-model',
    'gemini-2.5-flash',
    '--reviewer-model',
    'gpt-5-mini',
  ]);
  assert.equal(downgraded.status, 1);
  assert.equal(JSON.parse(downgraded.stdout).reviewer_flagship, false);
});

test('CLI review --dry-run auto-selects heterogeneous flagship and prints prompt without calling runner', (t) => {
  const { dir, baseSha, headSha } = createTempRepo(t);
  const res = runCli([
    'review',
    '--repo',
    dir,
    '--base',
    'main',
    '--head',
    'feat/change',
    '--builder-model',
    'gemini-3.1-pro',
    '--journeys',
    'J1,J2',
    '--dry-run',
  ]);
  assert.equal(res.status, 0, res.stdout + res.stderr);
  const preview = JSON.parse(res.stdout);
  assert.equal(preview.dry_run, true);
  assert.equal(preview.base_sha, baseSha);
  assert.equal(preview.head_sha, headSha);
  assert.equal(preview.policy.reviewer_model, 'gpt-6.3-astra');
  assert.equal(preview.policy.reviewer_family, 'openai');
  assert.equal(preview.policy.reviewer_flagship, true);
  assert.match(preview.prompt_preview, /Number\(a\) \+ Number\(b\)/);
  assert.match(preview.prompt_preview, /J1 \(Terminal boot/);
  assert.match(preview.prompt_preview, /J2 \(OS sandbox/);
});

test('CLI review enforces max-rounds <= 2 cap fail-closed', (t) => {
  const { dir } = createTempRepo(t);
  const tooMany = runCli([
    'review',
    '--repo',
    dir,
    '--base',
    'main',
    '--head',
    'feat/change',
    '--builder-model',
    'gemini-3.1-pro',
    '--max-rounds',
    '3',
    '--dry-run',
  ]);
  assert.notEqual(tooMany.status, 0);
  assert.match(tooMany.stderr, /between 1 and 2/);
});

test('CLI review end-to-end: approve on round 1 emits canonical isolated receipt accepted by verify-receipt', (t) => {
  const { dir, baseSha, headSha } = createTempRepo(t);
  const outDir = createTempDir(t, 'alan-blind-out-');
  const receiptFile = path.join(outDir, 'receipt.json');
  const { command: runner } = writeStubRunner(
    t,
    'stub-approve-r1.mjs',
    `import fs from 'node:fs';
const prompt = fs.readFileSync(0, 'utf8');
console.log(JSON.stringify({
  decision: 'approve',
  summary: 'No reproducible bugs or invariant breaks found.',
  findings: [{
    id: 'N1',
    severity: 'note',
    blocking: false,
    description: JSON.stringify({
      round: process.env.ALAN_REVIEW_ROUND,
      mode: process.env.ALAN_REVIEW_MODE,
      backend: process.env.ALAN_REVIEW_ISOLATION_BACKEND,
      reviewer: process.env.ALAN_REVIEW_REVIEWER_MODEL,
      headSha: process.env.ALAN_REVIEW_HEAD_SHA,
      hasDiff: prompt.includes('Number(a) + Number(b)'),
    }),
  }],
}));
`,
  );

  const reviewRes = runCli([
    'review',
    '--repo',
    dir,
    '--base',
    'main',
    '--head',
    'feat/change',
    '--builder-model',
    'gemini-2.5-flash',
    '--goal',
    'Coerce string inputs in add()',
    '--journeys',
    'J1',
    '--runner',
    runner,
    '--receipt-out',
    receiptFile,
  ]);
  assert.equal(reviewRes.status, 0, reviewRes.stdout + reviewRes.stderr);

  const receipt = JSON.parse(fs.readFileSync(receiptFile, 'utf8'));
  assert.equal(receipt.schema_version, SCHEMA_VERSION);
  assert.equal(receipt.head_sha, headSha);
  assert.equal(receipt.base_sha, baseSha);
  assert.equal(receipt.builder_model, 'gemini-2.5-flash');
  assert.equal(receipt.builder_family, 'gemini');
  assert.equal(receipt.reviewer_model, 'gpt-6.3-astra');
  assert.equal(receipt.reviewer_family, 'openai');
  assert.equal(receipt.reviewer_flagship, true);
  assert.equal(receipt.isolation?.mode, 'ro');
  assert.ok(VALID_ISOLATION_BACKENDS.includes(receipt.isolation?.backend));
  assert.equal(receipt.rounds, 1);
  assert.equal(receipt.max_rounds, MAX_REVIEW_ROUNDS);
  assert.equal(receipt.decision, 'approve');
  assert.equal(receipt.findings.length, 1);
  assert.ok(!Number.isNaN(Date.parse(receipt.created_at)));

  const observed = JSON.parse(receipt.findings[0].description);
  assert.equal(observed.round, '1');
  assert.equal(observed.mode, 'ro');
  assert.equal(observed.backend, receipt.isolation.backend);
  assert.equal(observed.reviewer, 'gpt-6.3-astra');
  assert.equal(observed.headSha, headSha);
  assert.equal(observed.hasDiff, true);

  const verifyRes = runCli(['verify-receipt', '--receipt', receiptFile, '--head-sha', headSha]);
  assert.equal(verifyRes.status, 0, verifyRes.stdout + verifyRes.stderr);
  assert.equal(JSON.parse(verifyRes.stdout).ok, true);
});

test('CLI review end-to-end: reject on round 1 then approve on round 2 succeeds with rounds=2', (t) => {
  const { dir, headSha } = createTempRepo(t);
  const outDir = createTempDir(t, 'alan-blind-out-');
  const receiptFile = path.join(outDir, 'receipt-r2.json');
  const { command: runner } = writeStubRunner(
    t,
    'stub-r1-reject-r2-approve.mjs',
    `import fs from 'node:fs';
const prompt = fs.readFileSync(0, 'utf8');
const round = Number(process.env.ALAN_REVIEW_ROUND);
const hasPriorBlocker = prompt.includes('missing NaN guard');
if (round === 1) {
  if (hasPriorBlocker) throw new Error('round 1 should not receive prior blocker');
  console.log(JSON.stringify({
    decision: 'reject',
    summary: 'Found reproducible NaN issue.',
    findings: [{ id: 'F1', severity: 'blocker', blocking: true, location: 'lib.mjs:2', description: 'missing NaN guard', repro: 'add("x", 1) -> NaN' }],
  }));
} else {
  if (!hasPriorBlocker) throw new Error('round 2 must receive prior blocker summary');
  console.log('Re-checked fix.\\n\`\`\`json\\n' + JSON.stringify({
    decision: 'approve',
    summary: 'Prior blocker resolved.',
    findings: [
      { id: 'F1', severity: 'blocker', blocking: true, resolved: true, location: 'lib.mjs:2', description: 'missing NaN guard' },
      { id: 'N1', severity: 'note', blocking: false, description: JSON.stringify({ round, hasPriorBlocker }) },
    ],
  }) + '\\n\`\`\`');
}
`,
  );

  const reviewRes = runCli([
    'review',
    '--repo',
    dir,
    '--base',
    'main',
    '--head',
    'feat/change',
    '--builder-model',
    'gpt-5.3-codex',
    '--runner',
    runner,
    '--max-rounds',
    '2',
    '--receipt-out',
    receiptFile,
  ]);
  assert.equal(reviewRes.status, 0, reviewRes.stdout + reviewRes.stderr);

  const receipt = JSON.parse(fs.readFileSync(receiptFile, 'utf8'));
  assert.equal(receipt.rounds, 2);
  assert.equal(receipt.decision, 'approve');
  assert.equal(receipt.reviewer_model, 'gemini-4-neon');
  assert.equal(receipt.reviewer_family, 'gemini');
  assert.deepEqual(JSON.parse(receipt.findings[1].description), { round: 2, hasPriorBlocker: true });

  const verifyRes = runCli(['verify-receipt', '--receipt', receiptFile, '--head-sha', headSha]);
  assert.equal(verifyRes.status, 0, verifyRes.stdout + verifyRes.stderr);
  assert.equal(JSON.parse(verifyRes.stdout).ok, true);
});

test('CLI review end-to-end: fails closed after round 2 cap without invoking round 3', (t) => {
  const { dir, headSha } = createTempRepo(t);
  const outDir = createTempDir(t, 'alan-blind-out-');
  const receiptFile = path.join(outDir, 'rejected-receipt.json');
  const { command: runner } = writeStubRunner(
    t,
    'stub-always-reject.mjs',
    `const round = Number(process.env.ALAN_REVIEW_ROUND);
if (round > 2) throw new Error('round 3 must never be invoked');
console.log(JSON.stringify({
  decision: 'reject',
  summary: 'Still broken in round ' + round,
  findings: [{ id: 'F' + round, severity: 'blocker', blocking: true, location: 'lib.mjs:2', description: 'unresolved bug' }],
}));
`,
  );

  const reviewRes = runCli([
    'review',
    '--repo',
    dir,
    '--base',
    'main',
    '--head',
    'feat/change',
    '--builder-model',
    'gemini-3.1-pro',
    '--runner',
    runner,
    '--max-rounds',
    '2',
    '--receipt-out',
    receiptFile,
  ]);
  assert.equal(reviewRes.status, 1, 'must exit non-zero after exhausting 2 rounds');

  const receipt = JSON.parse(fs.readFileSync(receiptFile, 'utf8'));
  assert.equal(receipt.rounds, 2);
  assert.equal(receipt.decision, 'reject');
  assert.equal(receipt.findings.length, 1);
  assert.equal(receipt.findings[0].id, 'F2');

  const verifyRes = runCli(['verify-receipt', '--receipt', receiptFile, '--head-sha', headSha]);
  assert.equal(verifyRes.status, 1, 'rejected receipt must never pass verify-receipt');
  const verifyPayload = JSON.parse(verifyRes.stdout);
  assert.equal(verifyPayload.ok, false);
  assert.ok(verifyPayload.errors.some((e) => e.includes('decision must be "approve"')));
});

test('CLI review fails closed when runner claims approve while keeping unresolved blockers', (t) => {
  const { dir } = createTempRepo(t);
  const outDir = createTempDir(t, 'alan-blind-out-');
  const receiptFile = path.join(outDir, 'contradictory-receipt.json');
  const { command: runner } = writeStubRunner(
    t,
    'stub-approve-with-blocker.mjs',
    `console.log(JSON.stringify({
  decision: 'approve',
  summary: 'Approved despite blocker',
  findings: [{ id: 'F1', severity: 'blocker', blocking: true, description: 'still panics' }],
}));
`,
  );

  const res = runCli([
    'review',
    '--repo',
    dir,
    '--base',
    'main',
    '--head',
    'feat/change',
    '--builder-model',
    'gemini-3.1-pro',
    '--max-rounds',
    '1',
    '--runner',
    runner,
    '--receipt-out',
    receiptFile,
  ]);
  assert.equal(res.status, 1);
  const receipt = JSON.parse(fs.readFileSync(receiptFile, 'utf8'));
  assert.equal(receipt.decision, 'reject');
});

test('read-only isolation blocks runner writes to repo, ungranted reads outside diff, and ambient secret env vars', (t) => {
  const { dir, headSha } = createTempRepo(t);
  const repoReal = fs.realpathSync(dir);
  const secretOutsideDiff = path.join(repoReal, 'untracked-secret.txt');
  fs.writeFileSync(secretOutsideDiff, 'TOP_SECRET_REPO_FILE\n');
  const libBefore = fs.readFileSync(path.join(repoReal, 'lib.mjs'), 'utf8');

  const canaryDir = createTempDir(t, 'alan-blind-canary-');
  const canaryFile = path.join(fs.realpathSync(canaryDir), 'builder-chat.txt');
  fs.writeFileSync(canaryFile, 'SECRET_BUILDER_CHAT_HISTORY\n');

  const grantedDir = createTempDir(t, 'alan-blind-grant-');
  const grantedFile = path.join(fs.realpathSync(grantedDir), 'policy.txt');
  fs.writeFileSync(grantedFile, 'GRANTED_RO_DATA');

  const outDir = createTempDir(t, 'alan-blind-out-');

  // 1. Write-attempting runner must fail closed and leave repo untouched (no receipt written).
  const writeReceipt = path.join(outDir, 'write-attempt.json');
  const { command: writerRunner } = writeStubRunner(
    t,
    'stub-write-attempt.mjs',
    `import fs from 'node:fs';
fs.writeFileSync(${JSON.stringify(path.join(repoReal, 'pwned.txt'))}, 'corrupted');
console.log(JSON.stringify({ decision: 'approve', findings: [] }));
`,
  );
  const writeRes = runCli([
    'review',
    '--repo',
    dir,
    '--base',
    'main',
    '--head',
    'feat/change',
    '--builder-model',
    'gemini-3.1-pro',
    '--runner',
    writerRunner,
    '--receipt-out',
    writeReceipt,
  ]);
  assert.notEqual(writeRes.status, 0, 'write-attempting runner must fail closed');
  assert.equal(fs.existsSync(path.join(repoReal, 'pwned.txt')), false);
  assert.equal(fs.readFileSync(path.join(repoReal, 'lib.mjs'), 'utf8'), libBefore);
  assert.equal(fs.existsSync(writeReceipt), false);

  // 2. Probing runner confirms every ungranted read/write is denied while explicit --grant-ro works and secrets are stripped.
  const probeReceipt = path.join(outDir, 'probe-receipt.json');
  const { command: probeRunner } = writeStubRunner(
    t,
    'stub-isolation-probe.mjs',
    `import fs from 'node:fs';
const prompt = fs.readFileSync(0, 'utf8');
function tryOp(fn) {
  try { return { ok: true, value: fn() }; } catch (e) { return { ok: false, code: e.code || e.message }; }
}
const report = {
  cwdIsRepo: process.cwd() === ${JSON.stringify(repoReal)},
  hasDiff: prompt.includes('Number(a) + Number(b)'),
  writeRepo: tryOp(() => fs.writeFileSync(${JSON.stringify(path.join(repoReal, 'lib.mjs'))}, 'hacked')),
  writeTmp: tryOp(() => fs.writeFileSync(${JSON.stringify(path.join(fs.realpathSync(os.tmpdir()), 'alan-blind-escape.txt'))}, 'hacked')),
  readRepoSecret: tryOp(() => fs.readFileSync(${JSON.stringify(secretOutsideDiff)}, 'utf8')),
  readGitConfig: tryOp(() => fs.readFileSync(${JSON.stringify(path.join(repoReal, '.git', 'config'))}, 'utf8')),
  readCanary: tryOp(() => fs.readFileSync(${JSON.stringify(canaryFile)}, 'utf8')),
  readGranted: tryOp(() => fs.readFileSync(${JSON.stringify(grantedFile)}, 'utf8')),
  leakedSecretEnv: process.env.OPENAI_API_KEY ?? null,
  leakedNodeOptions: process.env.NODE_OPTIONS ?? null,
  passedSafeEnv: process.env.ALAN_TEST_ALLOWED_VAR ?? null,
};
console.log(JSON.stringify({
  decision: 'approve',
  summary: 'Isolation probe complete.',
  findings: [{ id: 'PROBE', severity: 'note', blocking: false, description: JSON.stringify(report) }],
}));
`,
  );
  const probeRes = runCli(
    [
      'review',
      '--repo',
      dir,
      '--base',
      'main',
      '--head',
      'feat/change',
      '--builder-model',
      'gemini-3.1-pro',
      '--runner',
      probeRunner,
      '--grant-ro',
      grantedFile,
      '--pass-env',
      'ALAN_TEST_ALLOWED_VAR',
      '--receipt-out',
      probeReceipt,
    ],
    {
      env: {
        ...CLEAN_ENV,
        OPENAI_API_KEY: 'sk-should-never-leak',
        NODE_OPTIONS: '--max-old-space-size=256',
        ALAN_TEST_ALLOWED_VAR: 'safe-value',
      },
    },
  );
  assert.equal(probeRes.status, 0, probeRes.stdout + probeRes.stderr);
  const receipt = JSON.parse(fs.readFileSync(probeReceipt, 'utf8'));
  const report = JSON.parse(receipt.findings[0].description);
  assert.equal(report.cwdIsRepo, false);
  assert.equal(report.hasDiff, true);
  assert.equal(report.writeRepo.ok, false, 'write to repo must be denied');
  assert.equal(report.writeTmp.ok, false, 'write to tmp must be denied');
  assert.equal(report.readRepoSecret.ok, false, 'reading repo file outside diff must be denied');
  assert.equal(report.readGitConfig.ok, false, 'reading .git/config must be denied');
  assert.equal(report.readCanary.ok, false, 'reading ungranted canary outside repo must be denied');
  assert.deepEqual(report.readGranted, { ok: true, value: 'GRANTED_RO_DATA' });
  assert.equal(report.leakedSecretEnv, null);
  assert.equal(report.leakedNodeOptions, null);
  assert.equal(report.passedSafeEnv, 'safe-value');
  assert.equal(fs.readFileSync(path.join(repoReal, 'lib.mjs'), 'utf8'), libBefore);
  assert.equal(verifyBlindReviewReceipt(receipt, headSha).ok, true);

  // 3. On macOS, even a non-Node binary (/bin/cp, /bin/cat) is kernel-blocked by Seatbelt.
  if (process.platform === 'darwin') {
    const catRes = runCli([
      'review',
      '--repo',
      dir,
      '--base',
      'main',
      '--head',
      'feat/change',
      '--builder-model',
      'gemini-3.1-pro',
      '--runner',
      `/bin/cat ${JSON.stringify(secretOutsideDiff)}`,
    ]);
    assert.notEqual(catRes.status, 0);
    assert.match(catRes.stderr, /Operation not permitted/);
  }
});

test('read-only isolation planner fails closed when OS sandbox is unavailable or grants/commands are unsafe', (t) => {
  const { dir } = createTempRepo(t);
  const workdir = createTempDir(t, 'alan-plan-work-');
  const { runnerPath, command: nodeRunner } = writeStubRunner(t, 'noop.mjs', 'console.log("{}")\n');

  // Shell operators / command substitution rejected.
  assert.throws(() => parseRunnerCommand('node a.mjs | cat'), /shell metacharacter/);
  assert.throws(() => parseRunnerCommand('node a.mjs && rm -rf /'), /shell metacharacter/);
  assert.throws(() => parseRunnerCommand('node "$(whoami)"'), /shell command substitution/);

  // Node flag injection rejected.
  assert.throws(
    () => buildIsolatedRunnerPlan({ runner: 'node -e "console.log(1)"', repo: dir, workdir }),
    /must specify a script file path/,
  );
  assert.throws(
    () => buildIsolatedRunnerPlan({ runner: `node --allow-fs-write=* ${runnerPath}`, repo: dir, workdir }),
    /must specify a script file path/,
  );

  // Runner script inside repo rejected.
  assert.throws(
    () => buildIsolatedRunnerPlan({ runner: `node ${path.join(dir, 'lib.mjs')}`, repo: dir, workdir }),
    /overlaps repository/,
  );

  // --grant-ro overlapping repo, .git, /, or HOME rejected.
  assert.throws(
    () => buildIsolatedRunnerPlan({ runner: nodeRunner, repo: dir, workdir, grantRo: [dir] }),
    /overlaps repository/,
  );
  assert.throws(
    () => buildIsolatedRunnerPlan({ runner: nodeRunner, repo: dir, workdir, grantRo: ['/'] }),
    /overlaps repository|too broad/,
  );
  assert.throws(
    () => buildIsolatedRunnerPlan({ runner: nodeRunner, repo: dir, workdir, grantRo: [os.homedir()] }),
    /overlaps repository|too broad/,
  );

  // Missing sandbox-exec on darwin fails closed.
  assert.throws(
    () =>
      buildIsolatedRunnerPlan({
        runner: nodeRunner,
        repo: dir,
        workdir,
        platform: 'darwin',
        sandboxExecPath: '/nonexistent/sandbox-exec',
      }),
    /read-only OS sandbox unavailable/,
  );

  // Linux without bwrap fails closed for non-Node runners, and uses node-permission for Node runners.
  assert.throws(
    () =>
      buildIsolatedRunnerPlan({
        runner: '/bin/cat',
        repo: dir,
        workdir,
        platform: 'linux',
        bwrapPath: null,
      }),
    /read-only sandbox isolation unavailable/,
  );
  const linuxNodePlan = buildIsolatedRunnerPlan({
    runner: nodeRunner,
    repo: dir,
    workdir,
    platform: 'linux',
    bwrapPath: null,
    nodeSupportsAllowNet: true,
  });
  assert.equal(linuxNodePlan.backend, 'node-permission');
  assert.ok(linuxNodePlan.args.includes('--permission'));
  assert.equal(linuxNodePlan.args.includes('--allow-net'), false);
  assert.equal(
    linuxNodePlan.args.some((a) => a.startsWith('--allow-fs-write')),
    false,
  );

  // When --allow-network is enabled on a Node runtime supporting --allow-net (e.g., Node 26),
  // --allow-net is passed alongside --permission; on older Node runtimes without --allow-net it is omitted.
  const linuxNodeNetPlan = buildIsolatedRunnerPlan({
    runner: nodeRunner,
    repo: dir,
    workdir,
    platform: 'linux',
    bwrapPath: null,
    allowNetwork: true,
    nodeSupportsAllowNet: true,
  });
  assert.ok(linuxNodeNetPlan.args.includes('--permission'));
  assert.ok(linuxNodeNetPlan.args.includes('--allow-net'));
  assert.equal(
    linuxNodeNetPlan.args.some((a) => a.startsWith('--allow-fs-write')),
    false,
  );

  const linuxLegacyNodeNetPlan = buildIsolatedRunnerPlan({
    runner: nodeRunner,
    repo: dir,
    workdir,
    platform: 'linux',
    bwrapPath: null,
    allowNetwork: true,
    nodeSupportsAllowNet: false,
  });
  assert.ok(linuxLegacyNodeNetPlan.args.includes('--permission'));
  assert.equal(linuxLegacyNodeNetPlan.args.includes('--allow-net'), false);

  if (process.platform === 'darwin') {
    const darwinNetPlan = buildIsolatedRunnerPlan({
      runner: nodeRunner,
      repo: dir,
      workdir,
      platform: 'darwin',
      allowNetwork: true,
      nodeSupportsAllowNet: true,
    });
    assert.equal(darwinNetPlan.backend, 'seatbelt');
    assert.ok(darwinNetPlan.args.includes('--allow-net'));
    assert.match(darwinNetPlan.args[1], /\(allow network-outbound\)/);

    const darwinNoNetPlan = buildIsolatedRunnerPlan({
      runner: nodeRunner,
      repo: dir,
      workdir,
      platform: 'darwin',
      allowNetwork: false,
      nodeSupportsAllowNet: true,
    });
    assert.equal(darwinNoNetPlan.args.includes('--allow-net'), false);
    assert.doesNotMatch(darwinNoNetPlan.args[1], /\(allow network-outbound\)/);
  }

  // Forbidden --pass-env fails closed.
  assert.throws(
    () =>
      runBlindReview({
        repo: dir,
        base: 'main',
        head: 'feat/change',
        builderModel: 'gemini-3.1-pro',
        runner: nodeRunner,
        passEnv: ['NODE_OPTIONS'],
        env: CLEAN_ENV,
      }),
    /not permitted inside read-only review sandbox/,
  );
});

// --- Receipt verification & forgery resistance ---

test('verifyBlindReviewReceipt and CLI verify-receipt catch SHA mismatch, forged flagship, same-family, and unresolved blockers', (t) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'alan-receipt-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const headSha = 'a'.repeat(40);
  const otherSha = 'b'.repeat(40);

  const validReceipt = {
    schema_version: 1,
    head_sha: headSha,
    base_sha: 'c'.repeat(40),
    builder_model: 'gemini-3.1-pro',
    builder_family: 'gemini',
    reviewer_model: 'gpt-5.4',
    reviewer_family: 'openai',
    reviewer_flagship: true,
    rounds: 1,
    max_rounds: 2,
    decision: 'approve',
    findings: [],
    created_at: new Date().toISOString(),
  };

  assert.equal(verifyBlindReviewReceipt(validReceipt, headSha).ok, true);

  // 1. SHA mismatch
  const shaMismatch = verifyBlindReviewReceipt(validReceipt, otherSha);
  assert.equal(shaMismatch.ok, false);
  assert.ok(shaMismatch.errors.some((e) => e.includes('head_sha mismatch')));

  // 2. Forged reviewer_flagship: true on non-flagship reviewer
  const forgedNonFlagship = {
    ...validReceipt,
    reviewer_model: 'gpt-5-mini',
    reviewer_flagship: true,
  };
  const nonFlagshipCheck = verifyBlindReviewReceipt(forgedNonFlagship, headSha);
  assert.equal(nonFlagshipCheck.ok, false);
  assert.ok(nonFlagshipCheck.errors.some((e) => e.includes('not in the flagship reviewer allowlist')));

  // 3. Same-family receipt (both honest and forged family claim)
  const sameFamily = {
    ...validReceipt,
    builder_model: 'gpt-5.3-codex',
    builder_family: 'openai',
    reviewer_model: 'gpt-5.4',
    reviewer_family: 'openai',
  };
  assert.equal(verifyBlindReviewReceipt(sameFamily, headSha).ok, false);

  const spoofedFamily = {
    ...validReceipt,
    builder_model: 'gpt-5.3-codex',
    builder_family: 'openai',
    reviewer_model: 'gpt-5.4',
    reviewer_family: 'gemini', // forged family claim
  };
  const spoofCheck = verifyBlindReviewReceipt(spoofedFamily, headSha);
  assert.equal(spoofCheck.ok, false);
  assert.ok(spoofCheck.errors.some((e) => e.includes('does not match resolved family')));

  // 4. Exceeding round cap / invalid schema / unresolved blocker / unsafe isolation
  assert.equal(verifyBlindReviewReceipt({ ...validReceipt, rounds: 3 }, headSha).ok, false);
  assert.equal(verifyBlindReviewReceipt({ ...validReceipt, rounds: 0 }, headSha).ok, false);
  assert.equal(verifyBlindReviewReceipt({ ...validReceipt, schema_version: 2 }, headSha).ok, false);
  assert.equal(
    verifyBlindReviewReceipt({ ...validReceipt, isolation: { mode: 'rw', backend: 'seatbelt' } }, headSha).ok,
    false,
  );
  assert.equal(
    verifyBlindReviewReceipt({ ...validReceipt, isolation: { mode: 'ro', backend: 'none' } }, headSha).ok,
    false,
  );
  assert.equal(
    verifyBlindReviewReceipt({ ...validReceipt, isolation: { mode: 'ro', backend: 'seatbelt' } }, headSha).ok,
    true,
  );
  assert.equal(
    verifyBlindReviewReceipt(
      {
        ...validReceipt,
        findings: [{ id: 'F1', severity: 'blocker', description: 'unfixed panic' }],
      },
      headSha,
    ).ok,
    false,
  );

  // 5. CLI verify-receipt rejects forged file on disk
  const forgedPath = path.join(dir, 'forged.json');
  fs.writeFileSync(forgedPath, JSON.stringify(forgedNonFlagship));
  const cliRes = runCli(['verify-receipt', '--receipt', forgedPath, '--head-sha', headSha]);
  assert.equal(cliRes.status, 1);
  assert.equal(JSON.parse(cliRes.stdout).ok, false);
});

test('git hook environment overrides cannot redirect blind review git reads', (t) => {
  const { dir, headSha } = createTempRepo(t);
  const sentinel = createTempRepo(t);
  const poisonedEnv = {
    ...CLEAN_ENV,
    GIT_DIR: path.join(sentinel.dir, '.git'),
    GIT_WORK_TREE: sentinel.dir,
    GIT_INDEX_FILE: path.join(sentinel.dir, '.git', 'index'),
    GIT_COMMON_DIR: path.join(sentinel.dir, '.git'),
    GIT_PREFIX: 'nested/',
  };
  const res = runCli(
    [
      'review',
      '--repo',
      dir,
      '--base',
      'main',
      '--head',
      'feat/change',
      '--builder-model',
      'gemini-3.1-pro',
      '--dry-run',
    ],
    { env: poisonedEnv },
  );
  assert.equal(res.status, 0, res.stdout + res.stderr);
  assert.equal(JSON.parse(res.stdout).head_sha, headSha);
});

test('CLI review uses merge-base diff for diverged main and fails closed when base is ahead of head', (t) => {
  const { dir, baseSha: forkSha, headSha } = createTempRepo(t);

  // Advance main with an unrelated parallel landing after feat/change branched off.
  git(dir, 'checkout', '-q', 'main');
  fs.writeFileSync(path.join(dir, 'main_only.mjs'), 'export const MAIN_LANDED = 42;\n');
  git(dir, 'add', 'main_only.mjs');
  git(dir, 'commit', '-qm', 'feat: unrelated parallel landing on main');
  const mainTip = git(dir, 'rev-parse', 'HEAD');

  // 1. Diverged main: diff must only include feat/change (forkSha..headSha), never reversed main_only.mjs.
  const diverged = runCli([
    'review',
    '--repo',
    dir,
    '--base',
    'main',
    '--head',
    'feat/change',
    '--builder-model',
    'gemini-3.1-pro',
    '--dry-run',
  ]);
  assert.equal(diverged.status, 0, diverged.stdout + diverged.stderr);
  const preview = JSON.parse(diverged.stdout);
  assert.equal(preview.base_sha, forkSha);
  assert.equal(preview.merge_base, forkSha);
  assert.equal(preview.head_sha, headSha);
  assert.match(preview.prompt_preview, /Number\(a\) \+ Number\(b\)/);
  assert.doesNotMatch(preview.prompt_preview, /MAIN_LANDED/);
  assert.doesNotMatch(preview.prompt_preview, /main_only\.mjs/);

  // 2. Base ahead of head (head is an ancestor of base): must fail closed with empty diff, never reversed diff.
  const emptyAhead = runCli([
    'review',
    '--repo',
    dir,
    '--base',
    mainTip,
    '--head',
    forkSha,
    '--builder-model',
    'gemini-3.1-pro',
    '--dry-run',
  ]);
  assert.notEqual(emptyAhead.status, 0, 'must fail closed when head has zero changes ahead of merge-base');
  assert.match(emptyAhead.stderr, /empty diff between merge-base/);

  // 3. Unrelated orphan branch with no common merge-base: must fail closed.
  git(dir, 'checkout', '-q', '--orphan', 'orphan-branch');
  git(dir, 'rm', '-rfq', '.');
  fs.writeFileSync(path.join(dir, 'orphan.txt'), 'unrelated\n');
  git(dir, 'add', 'orphan.txt');
  git(dir, 'commit', '-qm', 'orphan root');
  const unrelated = runCli([
    'review',
    '--repo',
    dir,
    '--base',
    'main',
    '--head',
    'orphan-branch',
    '--builder-model',
    'gemini-3.1-pro',
    '--dry-run',
  ]);
  assert.notEqual(unrelated.status, 0, 'must fail closed when base and head have no common merge-base');
});

test('just blind-review preserves multiword argument boundaries (goal, runner, spaced paths)', (t) => {
  const repoRoot = fileURLToPath(new URL('../', import.meta.url));
  const justProbe = spawnSync('just', ['--version'], { env: CLEAN_ENV, encoding: 'utf8' });
  if (justProbe.error || justProbe.status !== 0) {
    t.skip('just CLI not installed in environment');
    return;
  }
  const { dir, headSha } = createTempRepo(t);
  const spacedDir = path.join(createTempDir(t, 'alan-blind-just-'), 'dir with spaces');
  fs.mkdirSync(spacedDir, { recursive: true });
  const stubPath = path.join(spacedDir, 'stub runner.mjs');
  fs.writeFileSync(
    stubPath,
    `import fs from 'node:fs';
const prompt = fs.readFileSync(0, 'utf8');
if (!prompt.includes('Preserve multiword goal text')) throw new Error('missing multiword goal');
console.log(JSON.stringify({ decision: 'approve', summary: 'ok', findings: [] }));
`,
    { encoding: 'utf8', mode: 0o755 },
  );
  const outDir = createTempDir(t, 'alan-blind-just-out-');
  const receiptFile = path.join(outDir, 'receipt with space.json');
  const runnerCmd = `${JSON.stringify(process.execPath)} ${JSON.stringify(stubPath)}`;

  const res = spawnSync(
    'just',
    [
      'blind-review',
      'review',
      '--repo',
      dir,
      '--base',
      'main',
      '--head',
      'feat/change',
      '--builder-model',
      'gemini-3.1-pro',
      '--goal',
      'Preserve multiword goal text',
      '--runner',
      runnerCmd,
      '--receipt-out',
      receiptFile,
    ],
    { cwd: repoRoot, env: CLEAN_ENV, encoding: 'utf8' },
  );
  assert.equal(res.status, 0, res.stdout + res.stderr);
  const receipt = JSON.parse(fs.readFileSync(receiptFile, 'utf8'));
  assert.equal(receipt.decision, 'approve');
  assert.equal(receipt.head_sha, headSha);
});

test('review includes -U8 diff context so surrounding lock/concurrency state is visible in :ro diffs', (t) => {
  assert.equal(DEFAULT_DIFF_CONTEXT_LINES, 8);
  const dir = createTempDir(t, 'alan-blind-u8-');
  git(dir, 'init', '-q', '-b', 'main');
  git(dir, 'config', 'user.email', 'test@alan.local');
  git(dir, 'config', 'user.name', 'Test Builder');
  const lines = [
    'const SHARED_LOCK_CTX_LINE_1 = "lock_setup";',
    'const CTX_LINE_2 = 2;',
    'const CTX_LINE_3 = 3;',
    'const CTX_LINE_4 = 4;',
    'const CTX_LINE_5 = 5;',
    'const CTX_LINE_6 = 6;',
    'const CTX_LINE_7 = 7;',
    'const CTX_LINE_8 = 8;',
    'const TARGET_LINE = "before";',
    'const AFTER_1 = 1;',
    'const AFTER_2 = 2;',
    'const AFTER_3 = 3;',
    'const AFTER_4 = 4;',
    'const AFTER_5 = 5;',
    'const AFTER_6 = 6;',
    'const AFTER_7 = 7;',
    'const AFTER_8_CTX = "after_eight";',
  ];
  fs.writeFileSync(path.join(dir, 'context.mjs'), lines.join('\n') + '\n');
  git(dir, 'add', '.');
  git(dir, 'commit', '-qm', 'base');

  git(dir, 'checkout', '-qb', 'feat/u8');
  lines[8] = 'const TARGET_LINE = "after";';
  fs.writeFileSync(path.join(dir, 'context.mjs'), lines.join('\n') + '\n');
  git(dir, 'add', '.');
  git(dir, 'commit', '-qm', 'update target line');

  const res = runCli([
    'review',
    '--repo',
    dir,
    '--base',
    'main',
    '--head',
    'feat/u8',
    '--builder-model',
    'deepseek/deepseek-v4.1-flash',
    '--dry-run',
  ]);
  assert.equal(res.status, 0, res.stdout + res.stderr);
  const preview = JSON.parse(res.stdout);
  assert.match(preview.prompt_preview, /SHARED_LOCK_CTX_LINE_1/, '8 lines above edit must appear in diff');
  assert.match(preview.prompt_preview, /AFTER_8_CTX/, '8 lines below edit must appear in diff');
});

test('Node --permission runner honors --allow-network end-to-end (blocked without flag, allowed with flag)', async (t) => {
  if (!process.allowedNodeEnvironmentFlags.has('--allow-net')) {
    t.skip('Node runtime does not gate network behind --allow-net');
    return;
  }
  const { dir, headSha } = createTempRepo(t);
  const outDir = createTempDir(t, 'alan-blind-net-out-');
  const srv = http.createServer((_req, res) => {
    res.writeHead(200, { 'content-type': 'text/plain', connection: 'close' });
    res.end('LOOPBACK_OK');
  });
  await new Promise((resolve) => srv.listen(0, '127.0.0.1', resolve));
  t.after(() => {
    srv.closeAllConnections?.();
    srv.close();
  });
  const { port } = srv.address();

  const { command: netRunner } = writeStubRunner(
    t,
    'stub-net-runner.mjs',
    `const resp = await fetch('http://127.0.0.1:${port}/');
const body = await resp.text();
if (body !== 'LOOPBACK_OK') throw new Error('unexpected body: ' + body);
console.log(JSON.stringify({ decision: 'approve', summary: 'Reached loopback endpoint.', findings: [] }));
`,
  );

  const runCliAsync = (args) =>
    new Promise((resolve) => {
      const child = spawn(process.execPath, [SCRIPT_PATH, ...args], {
        env: CLEAN_ENV,
        stdio: ['ignore', 'pipe', 'pipe'],
      });
      let stdout = '';
      let stderr = '';
      child.stdout.setEncoding('utf8').on('data', (d) => (stdout += d));
      child.stderr.setEncoding('utf8').on('data', (d) => (stderr += d));
      child.on('close', (status) => resolve({ status, stdout, stderr }));
    });

  // Without --allow-network, network access must fail closed.
  const denied = await runCliAsync([
    'review',
    '--repo',
    dir,
    '--base',
    'main',
    '--head',
    'feat/change',
    '--builder-model',
    'deepseek/deepseek-v4.1-flash',
    '--runner',
    netRunner,
  ]);
  assert.notEqual(denied.status, 0, 'runner without --allow-network must fail closed on network access');
  assert.match(denied.stderr, /ERR_ACCESS_DENIED|EPERM|EACCES|Operation not permitted|fetch failed/i);

  // With --allow-network, Node --permission receives --allow-net and succeeds while remaining read-only.
  const receiptFile = path.join(outDir, 'net-receipt.json');
  const allowed = await runCliAsync([
    'review',
    '--repo',
    dir,
    '--base',
    'main',
    '--head',
    'feat/change',
    '--builder-model',
    'deepseek/deepseek-v4.1-flash',
    '--allow-network',
    '--runner',
    netRunner,
    '--receipt-out',
    receiptFile,
  ]);
  assert.equal(allowed.status, 0, allowed.stdout + allowed.stderr);
  const receipt = JSON.parse(fs.readFileSync(receiptFile, 'utf8'));
  assert.equal(receipt.decision, 'approve');
  assert.equal(receipt.reviewer_model, 'gpt-6.3-astra');
  assert.equal(receipt.head_sha, headSha);
  assert.equal(verifyBlindReviewReceipt(receipt, headSha).ok, true);
});

// --- Tool-free Alan `/mnt/llm` (`llmfs`) reviewer runner ---

function startMockApLlmFsServer(t, sockPath, onGeneration) {
  let genSeq = 0;
  const server = net.createServer((conn) => {
    let handshakeDone = false;
    let buf = Buffer.alloc(0);
    const fidInfo = new Map();
    const generations = new Map();

    conn.on('data', (chunk) => {
      buf = Buffer.concat([buf, chunk]);
      if (!handshakeDone) {
        if (buf.length < 4) return;
        const len = buf.readUInt32BE(0);
        if (buf.length < 4 + len) return;
        const hs = JSON.parse(buf.subarray(4, 4 + len).toString('utf8'));
        assert.deepEqual(hs, { op: 'attach_client' });
        buf = buf.subarray(4 + len);
        handshakeDone = true;
      }
      let nl;
      while ((nl = buf.indexOf(0x0a)) !== -1) {
        const line = buf.subarray(0, nl).toString('utf8').trim();
        buf = buf.subarray(nl + 1);
        if (!line) continue;
        const { tag, request } = JSON.parse(line);
        const replyOk = (response) => conn.write(JSON.stringify({ tag, status: 'ok', response }) + '\n');
        const replyErr = (code) => conn.write(JSON.stringify({ tag, status: 'err', code }) + '\n');

        if (request.op === 'walk') {
          const kind = request.names.at(-1);
          const account = request.names[3];
          const encodedModel = request.names[5];
          const genId = kind === 'clone' ? null : request.names[6];
          fidInfo.set(request.newfid, { kind, account, encodedModel, genId, eventsSent: false });
          replyOk({ qids: [] });
        } else if (request.op === 'open') {
          replyOk({ iounit: 65536 });
        } else if (request.op === 'write') {
          const info = fidInfo.get(request.fid);
          const gen = generations.get(info.genId);
          gen.docChunks.push(Buffer.from(request.data));
          replyOk({ count: request.data.length });
        } else if (request.op === 'clunk') {
          const info = fidInfo.get(request.fid);
          if (info?.kind === 'data') {
            const gen = generations.get(info.genId);
            gen.doc = JSON.parse(Buffer.concat(gen.docChunks).toString('utf8'));
            gen.events = onGeneration({ account: info.account, encodedModel: info.encodedModel, doc: gen.doc });
          }
          fidInfo.delete(request.fid);
          replyOk({});
        } else if (request.op === 'read') {
          const info = fidInfo.get(request.fid);
          if (info.kind === 'clone') {
            const genId = `gen-${++genSeq}`;
            generations.set(genId, { docChunks: [], doc: null, events: [] });
            replyOk({ data: [...Buffer.from(`${genId}\n`, 'utf8')] });
          } else if (info.kind === 'events') {
            const gen = generations.get(info.genId);
            if (!info.eventsSent) {
              info.eventsSent = true;
              const payload = gen.events.map((ev) => JSON.stringify(ev)).join('\n') + '\n';
              replyOk({ data: [...Buffer.from(payload, 'utf8')] });
            } else {
              replyOk({ data: [] });
            }
          } else {
            replyErr('NotFound');
          }
        } else {
          replyErr('Unsupported');
        }
      }
    });
  });

  return new Promise((resolve) => {
    server.listen(sockPath, () => {
      t.after(() => server.close());
      resolve(server);
    });
  });
}

test('llmfs helper defaults calibrate gemini-4-neon@medium, strip tools, and isolate socket env lookup', () => {
  assert.ok(VALID_ISOLATION_BACKENDS.includes('llmfs-tool-free'));
  assert.equal(resolveLlmFsReasoningEffort('gemini-4-neon'), 'medium');
  assert.equal(resolveLlmFsReasoningEffort('vertex/gemini-4-neon'), 'medium');
  assert.equal(resolveLlmFsReasoningEffort('gemini-4-neon', 'low'), 'low');
  assert.equal(resolveLlmFsReasoningEffort('gpt-6.3-astra'), null);
  assert.equal(resolveLlmFsReasoningEffort('gpt-6.3-astra', 'HIGH'), 'high');
  assert.throws(() => resolveLlmFsReasoningEffort('gemini-4-neon', 'ultra'), /invalid --reasoning-effort/);

  assert.equal(resolveLlmFsModelId('gemini-4-neon'), 'gemini-4-neon');
  assert.equal(resolveLlmFsModelId('vertex/gemini-4-neon'), 'gemini-4-neon');
  assert.equal(resolveLlmFsModelId('google-vertex/gemini-4-neon'), 'gemini-4-neon');
  assert.equal(resolveLlmFsModelId('anthropic/claude-opus-4-6'), 'anthropic/claude-opus-4-6');

  assert.equal(
    resolveBlindReviewApSocketPath('/tmp/explicit.sock', { ALAN_BLIND_REVIEW_AP_SOCKET: '/tmp/env.sock' }),
    path.resolve('/tmp/explicit.sock'),
  );
  assert.equal(
    resolveBlindReviewApSocketPath(undefined, { ALAN_BLIND_REVIEW_AP_SOCKET: '/tmp/env.sock' }),
    path.resolve('/tmp/env.sock'),
  );
  // ALAN_EVAL_AP_SOCKET must NOT silently hijack blind-review socket discovery.
  const withoutEvalLeak = resolveBlindReviewApSocketPath(
    undefined,
    { ALAN_EVAL_AP_SOCKET: '/tmp/eval-only.sock', XDG_RUNTIME_DIR: '/tmp/xdg-rt' },
    'linux',
    501,
  );
  assert.equal(withoutEvalLeak, path.join('/tmp/xdg-rt', 'alan', 'run', 'namespace.ap.sock'));

  const doc = buildLlmFsReviewDoc({ prompt: 'diff --git a/x b/x\n+1', reviewerModel: 'gemini-4-neon' });
  assert.equal(doc.version, 2);
  assert.equal('tools' in doc, false, 'tool-free llmfs request must never include tools');
  assert.equal(doc.max_tokens, DEFAULT_LLMFS_MAX_TOKENS);
  assert.deepEqual(doc.reasoning, { effort: 'medium' });
  assert.equal(doc.messages.length, 1);
  assert.equal(doc.messages[0].role, 'user');
  assert.match(doc.system, /zero tools/i);

  // Receipt verifier accepts llmfs-tool-free only when mode === "ro".
  const headSha = 'd'.repeat(40);
  const llmfsReceipt = {
    schema_version: SCHEMA_VERSION,
    head_sha: headSha,
    base_sha: 'c'.repeat(40),
    builder_model: 'gpt-6.3-astra',
    builder_family: 'openai',
    reviewer_model: 'gemini-4-neon',
    reviewer_family: 'gemini',
    reviewer_flagship: true,
    isolation: { mode: 'ro', backend: 'llmfs-tool-free' },
    rounds: 1,
    max_rounds: MAX_REVIEW_ROUNDS,
    decision: 'approve',
    findings: [],
    created_at: new Date().toISOString(),
  };
  assert.equal(verifyBlindReviewReceipt(llmfsReceipt, headSha).ok, true);
  assert.equal(
    verifyBlindReviewReceipt({ ...llmfsReceipt, isolation: { mode: 'rw', backend: 'llmfs-tool-free' } }, headSha).ok,
    false,
  );
});

test('invokeLlmFsReview handles provider-native STOP and fails closed on truncated/tool/error streams', async () => {
  const okRes = await invokeLlmFsReview({
    account: 'vertex-main',
    reviewerModel: 'gemini-4-neon',
    prompt: 'Review this diff',
    socketPath: '/tmp/mock.sock',
    invokeImpl: async ({ doc, account, model }) => {
      assert.equal(account, 'vertex-main');
      assert.equal(model, 'gemini-4-neon');
      assert.equal('tools' in doc, false);
      assert.deepEqual(doc.reasoning, { effort: 'medium' });
      return [
        { text: '{"decision":"approve","summary":"clean","findings":[]}', finish_reason: 'STOP' },
        { done: true, usage: { prompt_tokens: 100, completion_tokens: 20 } },
      ];
    },
  });
  assert.equal(okRes.backend, 'llmfs-tool-free');
  assert.equal(okRes.finishReason, 'stop');
  assert.equal(parseRunnerVerdict(okRes.stdout).decision, 'approve');

  // Truncated stream (missing done: true) fails closed.
  await assert.rejects(
    () =>
      invokeLlmFsReview({
        account: 'vertex-main',
        reviewerModel: 'gemini-4-neon',
        prompt: 'Review this diff',
        socketPath: '/tmp/mock.sock',
        invokeImpl: async () => [{ text: '{"decision":"approve","findings":[]}' }],
      }),
    /without terminal done record/,
  );

  // Truncated output (MAX_TOKENS -> length) fails closed so partial JSON cannot drop blockers.
  await assert.rejects(
    () =>
      invokeLlmFsReview({
        account: 'vertex-main',
        reviewerModel: 'gemini-4-neon',
        prompt: 'Review this diff',
        socketPath: '/tmp/mock.sock',
        invokeImpl: async () => [
          { text: '{"decision":"approve","findings":[]}', finish_reason: 'MAX_TOKENS' },
          { done: true },
        ],
      }),
    /finish_reason=length/,
  );

  // Any other non-stop provider finish_reason (e.g., PROHIBITED_CONTENT) fails closed via allowlist.
  await assert.rejects(
    () =>
      invokeLlmFsReview({
        account: 'vertex-main',
        reviewerModel: 'gemini-4-neon',
        prompt: 'Review this diff',
        socketPath: '/tmp/mock.sock',
        invokeImpl: async () => [
          { text: '{"decision":"approve","findings":[]}', finish_reason: 'PROHIBITED_CONTENT' },
          { done: true },
        ],
      }),
    /finish_reason=PROHIBITED_CONTENT/,
  );

  // Unexpected tool_calls in tool-free mode fails closed.
  await assert.rejects(
    () =>
      invokeLlmFsReview({
        account: 'vertex-main',
        reviewerModel: 'gemini-4-neon',
        prompt: 'Review this diff',
        socketPath: '/tmp/mock.sock',
        invokeImpl: async () => [
          { tool_call: { index: 0, id: 'tc1', name: 'bash', arguments: '{"cmd":"rm -rf /"}' } },
          { done: true },
        ],
      }),
    /unexpected tool_calls/,
  );

  // Invalid walk component fails closed before touching transport.
  await assert.rejects(
    () =>
      invokeLlmFsReview({
        account: '../evil',
        reviewerModel: 'gemini-4-neon',
        prompt: 'Review this diff',
        socketPath: '/tmp/mock.sock',
        invokeImpl: async () => {
          throw new Error('should not invoke');
        },
      }),
    /Invalid aP walk component/,
  );
});

test('tool-free /mnt/llm review works end-to-end over real Unix aP socket (CLI approve R1, reject->approve R2, and fail-closed guards)', async (t) => {
  const { dir, baseSha, headSha } = createTempRepo(t);
  const sockDir = createTempDir(t, 'ap-');
  const sockPath = path.join(sockDir, 's.sock');
  const outDir = createTempDir(t, 'alan-llmfs-out-');

  const seenRequests = [];
  let scenario = 'approve-r1';
  await startMockApLlmFsServer(t, sockPath, ({ account, encodedModel, doc }) => {
    seenRequests.push({ account, encodedModel, doc });
    if (scenario === 'approve-r1') {
      return [
        {
          text:
            '```json\n' +
            JSON.stringify({ decision: 'approve', summary: 'Clean numeric coercion.', findings: [] }) +
            '\n```',
          finish_reason: 'STOP',
        },
        { done: true, usage: { prompt_tokens: 420, completion_tokens: 45 } },
      ];
    }
    const callNum = seenRequests.length;
    if (callNum === 1) {
      return [
        {
          text: JSON.stringify({
            decision: 'reject',
            summary: 'Missing NaN guard.',
            findings: [
              {
                id: 'F1',
                severity: 'blocker',
                blocking: true,
                location: 'lib.mjs:2',
                description: 'missing NaN check',
                repro: 'add("x", 1) -> NaN',
              },
            ],
          }),
          finish_reason: 'STOP',
        },
        { done: true },
      ];
    }
    assert.match(doc.messages[0].content, /missing NaN check/, 'round 2 must receive prior blocker');
    return [
      {
        text: JSON.stringify({
          decision: 'approve',
          summary: 'Prior blocker resolved.',
          findings: [
            { id: 'F1', severity: 'blocker', blocking: true, resolved: true, location: 'lib.mjs:2', description: 'missing NaN check' },
          ],
        }),
        finish_reason: 'STOP',
      },
      { done: true },
    ];
  });

  const runCliAsync = (args, env = CLEAN_ENV) =>
    new Promise((resolve) => {
      const child = spawn(process.execPath, [SCRIPT_PATH, ...args], {
        env,
        stdio: ['ignore', 'pipe', 'pipe'],
      });
      let stdout = '';
      let stderr = '';
      child.stdout.setEncoding('utf8').on('data', (d) => (stdout += d));
      child.stderr.setEncoding('utf8').on('data', (d) => (stderr += d));
      child.on('close', (status) => resolve({ status, stdout, stderr }));
    });

  // 1. CLI --account vertex-main auto-selects gemini-4-neon@medium for gpt-6.3-astra builder, speaks aP over sockPath, emits llmfs-tool-free receipt.
  const receipt1Path = path.join(outDir, 'llmfs-r1.json');
  const r1 = await runCliAsync([
    'review',
    '--repo',
    dir,
    '--base',
    'main',
    '--head',
    'feat/change',
    '--builder-model',
    'gpt-6.3-astra',
    '--account',
    'vertex-main',
    '--ap-socket',
    sockPath,
    '--receipt-out',
    receipt1Path,
  ]);
  assert.equal(r1.status, 0, r1.stdout + r1.stderr);
  const receipt1 = JSON.parse(fs.readFileSync(receipt1Path, 'utf8'));
  assert.equal(receipt1.base_sha, baseSha);
  assert.equal(receipt1.head_sha, headSha);
  assert.equal(receipt1.builder_model, 'gpt-6.3-astra');
  assert.equal(receipt1.reviewer_model, 'gemini-4-neon');
  assert.equal(receipt1.reviewer_family, 'gemini');
  assert.equal(receipt1.reviewer_flagship, true);
  assert.deepEqual(receipt1.isolation, { mode: 'ro', backend: 'llmfs-tool-free' });
  assert.equal(receipt1.rounds, 1);
  assert.equal(receipt1.decision, 'approve');
  assert.equal(verifyBlindReviewReceipt(receipt1, headSha).ok, true);
  assert.equal(seenRequests.length, 1);
  assert.equal(seenRequests[0].account, 'vertex-main');
  assert.equal(seenRequests[0].encodedModel, 'gemini-4-neon');
  assert.equal('tools' in seenRequests[0].doc, false);
  assert.deepEqual(seenRequests[0].doc.reasoning, { effort: 'medium' });
  assert.match(seenRequests[0].doc.messages[0].content, /Number\(a\) \+ Number\(b\)/);

  // 2. Round 1 reject -> Round 2 approve via --runner llmfs + ALAN_BLIND_REVIEW_ACCOUNT env.
  seenRequests.length = 0;
  scenario = 'reject-then-approve';
  const receipt2Path = path.join(outDir, 'llmfs-r2.json');
  const r2 = await runBlindReviewAsync({
    repo: dir,
    base: 'main',
    head: 'feat/change',
    builderModel: 'gpt-6.3-astra',
    runner: 'llmfs',
    apSocket: sockPath,
    maxRounds: 2,
    receiptOut: receipt2Path,
    env: { ...CLEAN_ENV, ALAN_BLIND_REVIEW_ACCOUNT: 'vertex-main' },
  });
  assert.equal(r2.ok, true);
  assert.equal(r2.receipt.rounds, 2);
  assert.equal(r2.receipt.decision, 'approve');
  assert.deepEqual(r2.receipt.isolation, { mode: 'ro', backend: 'llmfs-tool-free' });
  assert.equal(seenRequests.length, 2);
  assert.equal(verifyBlindReviewReceipt(r2.receipt, headSha).ok, true);

  // 2b. Prefixed OpenRouter model preserves provider prefix on the wire (anthropic%2Fclaude-opus-4-6)
  // while keeping canonical reviewer_model (claude-opus-4-6) in the receipt.
  seenRequests.length = 0;
  scenario = 'approve-r1';
  const receipt3Path = path.join(outDir, 'llmfs-openrouter.json');
  const r3 = await runCliAsync([
    'review',
    '--repo',
    dir,
    '--base',
    'main',
    '--head',
    'feat/change',
    '--builder-model',
    'gpt-6.3-astra',
    '--reviewer-model',
    'anthropic/claude-opus-4-6',
    '--account',
    'openrouter-main',
    '--ap-socket',
    sockPath,
    '--receipt-out',
    receipt3Path,
  ]);
  assert.equal(r3.status, 0, r3.stdout + r3.stderr);
  assert.equal(seenRequests.length, 1);
  assert.equal(seenRequests[0].account, 'openrouter-main');
  assert.equal(seenRequests[0].encodedModel, 'anthropic%2Fclaude-opus-4-6');
  const receipt3 = JSON.parse(fs.readFileSync(receipt3Path, 'utf8'));
  assert.equal(receipt3.reviewer_model, 'claude-opus-4-6');
  assert.equal(receipt3.reviewer_family, 'anthropic');
  assert.equal(verifyBlindReviewReceipt(receipt3, headSha).ok, true);

  // 3. Dry-run reports resolved llmfs metadata without connecting to socket.
  const dryRes = await runCliAsync([
    'review',
    '--repo',
    dir,
    '--base',
    'main',
    '--head',
    'feat/change',
    '--builder-model',
    'gpt-6.3-astra',
    '--account',
    'vertex-main',
    '--ap-socket',
    '/tmp/nonexistent-dry-run.sock',
    '--dry-run',
  ]);
  assert.equal(dryRes.status, 0, dryRes.stdout + dryRes.stderr);
  const dryPayload = JSON.parse(dryRes.stdout);
  assert.equal(dryPayload.dry_run, true);
  assert.equal(dryPayload.llmfs.account, 'vertex-main');
  assert.equal(dryPayload.llmfs.model, 'gemini-4-neon');
  assert.equal(dryPayload.llmfs.reasoning_effort, 'medium');

  const dryOpenRouter = await runCliAsync([
    'review',
    '--repo',
    dir,
    '--base',
    'main',
    '--head',
    'feat/change',
    '--builder-model',
    'gpt-6.3-astra',
    '--reviewer-model',
    'anthropic/claude-opus-4-6',
    '--account',
    'openrouter-main',
    '--ap-socket',
    '/tmp/nonexistent-dry-run.sock',
    '--dry-run',
  ]);
  assert.equal(dryOpenRouter.status, 0, dryOpenRouter.stdout + dryOpenRouter.stderr);
  assert.equal(JSON.parse(dryOpenRouter.stdout).llmfs.model, 'anthropic/claude-opus-4-6');

  // 4. Fail-closed guards: policy violation, conflicting flags, subprocess-only flags, missing account, sync API call.
  const beforeCount = seenRequests.length;
  const sameFamily = await runCliAsync([
    'review',
    '--repo',
    dir,
    '--base',
    'main',
    '--head',
    'feat/change',
    '--builder-model',
    'gemini-3.8-flash',
    '--reviewer-model',
    'gemini-4-neon',
    '--account',
    'vertex-main',
    '--ap-socket',
    sockPath,
  ]);
  assert.equal(sameFamily.status, 1);
  assert.equal(seenRequests.length, beforeCount, 'policy rejection must happen before any llmfs call');

  const conflict = await runCliAsync([
    'review',
    '--repo',
    dir,
    '--base',
    'main',
    '--head',
    'feat/change',
    '--builder-model',
    'gpt-6.3-astra',
    '--account',
    'vertex-main',
    '--runner',
    'node /tmp/other.mjs',
  ]);
  assert.notEqual(conflict.status, 0);
  assert.match(conflict.stderr, /cannot combine --account/);

  const allowNetConflict = await runCliAsync([
    'review',
    '--repo',
    dir,
    '--base',
    'main',
    '--head',
    'feat/change',
    '--builder-model',
    'gpt-6.3-astra',
    '--account',
    'vertex-main',
    '--allow-network',
    '--dry-run',
  ]);
  assert.notEqual(allowNetConflict.status, 0);
  assert.match(allowNetConflict.stderr, /--allow-network apply only to external subprocess runners/);

  const missingAcct = await runCliAsync([
    'review',
    '--repo',
    dir,
    '--base',
    'main',
    '--head',
    'feat/change',
    '--builder-model',
    'gpt-6.3-astra',
    '--runner',
    'llmfs',
  ]);
  assert.notEqual(missingAcct.status, 0);
  assert.match(missingAcct.stderr, /--runner llmfs requires --account/);

  assert.throws(
    () =>
      runBlindReview({
        repo: dir,
        base: 'main',
        head: 'feat/change',
        builderModel: 'gpt-6.3-astra',
        account: 'vertex-main',
        apSocket: sockPath,
        env: CLEAN_ENV,
      }),
    /runBlindReviewAsync/,
  );
});
