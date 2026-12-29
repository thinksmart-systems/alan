import { test } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { execFileSync, spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import {
  DEFAULT_FLAGSHIP_REVIEWERS,
  MAX_REVIEW_ROUNDS,
  SCHEMA_VERSION,
  buildBlindReviewPrompt,
  loadFlagshipAllowlist,
  parseRunnerVerdict,
  resolveModelFamily,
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

function writeStubRunner(dir, name, source) {
  const runnerPath = path.join(dir, name);
  fs.writeFileSync(runnerPath, source, { encoding: 'utf8', mode: 0o755 });
  return `${JSON.stringify(process.execPath)} ${JSON.stringify(runnerPath)}`;
}

// --- Policy, family resolution, allowlist & auto-selection ---

test('resolveModelFamily maps flagship, fast, and provider-prefixed IDs and fails closed on conflicts', () => {
  assert.equal(resolveModelFamily('gpt-5.4'), 'openai');
  assert.equal(resolveModelFamily('gpt-5.3-codex'), 'openai');
  assert.equal(resolveModelFamily('gpt-5-mini'), 'openai');
  assert.equal(resolveModelFamily('o4-mini'), 'openai');
  assert.equal(resolveModelFamily('openrouter/openai/gpt-5.4'), 'openai');

  assert.equal(resolveModelFamily('gemini-3.1-pro'), 'gemini');
  assert.equal(resolveModelFamily('gemini-2.5-flash'), 'gemini');
  assert.equal(resolveModelFamily('vertex/gemini-3.1-pro'), 'gemini');

  assert.equal(resolveModelFamily('claude-opus-4-6'), 'anthropic');
  assert.equal(resolveModelFamily('claude-haiku-4-5'), 'anthropic');
  assert.equal(resolveModelFamily('anthropic/claude-opus-4-6'), 'anthropic');

  assert.equal(resolveModelFamily('deepseek-r1'), 'deepseek');
  assert.equal(resolveModelFamily('unknown-custom-model'), null);
  assert.equal(resolveModelFamily(''), null);
  // Contradictory provider prefix vs model basename must fail closed.
  assert.equal(resolveModelFamily('anthropic/gpt-5.4'), null);
  assert.equal(resolveModelFamily('openai/gemini-3.1-pro'), null);
});

test('validateReviewerPolicy rejects same-family review across all families', () => {
  const pairs = [
    ['gpt-5.3-codex', 'gpt-5.4'],
    ['gpt-5-mini', 'gpt-5.4'],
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

test('validateReviewerPolicy rejects non-flagship reviewers (no downgrade)', () => {
  const pairs = [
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
    ['gemini-2.5-flash', 'gpt-5.4', 'gemini', 'openai'],
    ['gpt-5-mini', 'gemini-3.1-pro', 'openai', 'gemini'],
    ['claude-haiku-4-5', 'gpt-5.4', 'anthropic', 'openai'],
    ['gemini-3.1-pro', 'openai/gpt-5.4', 'gemini', 'openai'],
  ];
  for (const [builderModel, reviewerModel, expectedBuilderFamily, expectedReviewerFamily] of pairs) {
    const result = validateReviewerPolicy({ builderModel, reviewerModel });
    assert.equal(result.ok, true, `expected acceptance for ${builderModel} -> ${reviewerModel}: ${result.errors}`);
    assert.equal(result.builder_family, expectedBuilderFamily);
    assert.equal(result.reviewer_family, expectedReviewerFamily);
    assert.equal(result.reviewer_flagship, true);
  }
});

test('selectFlagshipReviewer auto-selects an eligible heterogeneous flagship reviewer', () => {
  assert.ok(DEFAULT_FLAGSHIP_REVIEWERS.length >= 3);

  const forGemini = selectFlagshipReviewer({ builderModel: 'gemini-3.1-pro' });
  assert.equal(forGemini.family, 'openai');
  assert.equal(forGemini.id, 'gpt-5.4');

  const forOpenAi = selectFlagshipReviewer({ builderModel: 'gpt-5.3-codex' });
  assert.equal(forOpenAi.family, 'gemini');
  assert.equal(forOpenAi.id, 'gemini-3.1-pro');

  const forFastOpenAi = selectFlagshipReviewer({ builderModel: 'gpt-5-mini' });
  assert.equal(forFastOpenAi.family, 'gemini');

  const forAnthropic = selectFlagshipReviewer({ builderModel: 'claude-opus-4-6' });
  assert.equal(forAnthropic.family, 'openai');

  const preferredClaude = selectFlagshipReviewer({
    builderModel: 'gpt-5.4',
    preferredFamily: 'anthropic',
  });
  assert.equal(preferredClaude.family, 'anthropic');

  assert.throws(
    () => selectFlagshipReviewer({ builderModel: 'gpt-5.4', preferredFamily: 'openai' }),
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
  assert.equal(preview.policy.reviewer_model, 'gpt-5.4');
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

test('CLI review end-to-end: approve on round 1 emits canonical receipt accepted by verify-receipt', (t) => {
  const { dir, baseSha, headSha } = createTempRepo(t);
  const logFile = path.join(dir, 'runner-log.json');
  const receiptFile = path.join(dir, 'out', 'receipt.json');
  const runner = writeStubRunner(
    dir,
    'stub-approve-r1.mjs',
    `import fs from 'node:fs';
const prompt = fs.readFileSync(0, 'utf8');
fs.writeFileSync(${JSON.stringify(logFile)}, JSON.stringify({
  round: process.env.ALAN_REVIEW_ROUND,
  mode: process.env.ALAN_REVIEW_MODE,
  reviewer: process.env.ALAN_REVIEW_REVIEWER_MODEL,
  headSha: process.env.ALAN_REVIEW_HEAD_SHA,
  hasDiff: prompt.includes('Number(a) + Number(b)'),
}));
console.log(JSON.stringify({
  decision: 'approve',
  summary: 'No reproducible bugs or invariant breaks found.',
  findings: [{ id: 'N1', severity: 'note', blocking: false, description: 'Clean numeric coercion.' }],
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

  const runnerLog = JSON.parse(fs.readFileSync(logFile, 'utf8'));
  assert.equal(runnerLog.round, '1');
  assert.equal(runnerLog.mode, 'ro');
  assert.equal(runnerLog.reviewer, 'gpt-5.4');
  assert.equal(runnerLog.headSha, headSha);
  assert.equal(runnerLog.hasDiff, true);

  const receipt = JSON.parse(fs.readFileSync(receiptFile, 'utf8'));
  assert.equal(receipt.schema_version, SCHEMA_VERSION);
  assert.equal(receipt.head_sha, headSha);
  assert.equal(receipt.base_sha, baseSha);
  assert.equal(receipt.builder_model, 'gemini-2.5-flash');
  assert.equal(receipt.builder_family, 'gemini');
  assert.equal(receipt.reviewer_model, 'gpt-5.4');
  assert.equal(receipt.reviewer_family, 'openai');
  assert.equal(receipt.reviewer_flagship, true);
  assert.equal(receipt.rounds, 1);
  assert.equal(receipt.max_rounds, MAX_REVIEW_ROUNDS);
  assert.equal(receipt.decision, 'approve');
  assert.equal(receipt.findings.length, 1);
  assert.ok(!Number.isNaN(Date.parse(receipt.created_at)));

  const verifyRes = runCli(['verify-receipt', '--receipt', receiptFile, '--head-sha', headSha]);
  assert.equal(verifyRes.status, 0, verifyRes.stdout + verifyRes.stderr);
  assert.equal(JSON.parse(verifyRes.stdout).ok, true);
});

test('CLI review end-to-end: reject on round 1 then approve on round 2 succeeds with rounds=2', (t) => {
  const { dir, headSha } = createTempRepo(t);
  const invocationsFile = path.join(dir, 'invocations.jsonl');
  const receiptFile = path.join(dir, 'receipt-r2.json');
  const runner = writeStubRunner(
    dir,
    'stub-r1-reject-r2-approve.mjs',
    `import fs from 'node:fs';
const prompt = fs.readFileSync(0, 'utf8');
const round = Number(process.env.ALAN_REVIEW_ROUND);
fs.appendFileSync(${JSON.stringify(invocationsFile)}, JSON.stringify({
  round,
  hasPriorBlocker: prompt.includes('missing NaN guard'),
}) + '\\n');
if (round === 1) {
  console.log(JSON.stringify({
    decision: 'reject',
    summary: 'Found reproducible NaN issue.',
    findings: [{ id: 'F1', severity: 'blocker', blocking: true, location: 'lib.mjs:2', description: 'missing NaN guard', repro: 'add("x", 1) -> NaN' }],
  }));
} else {
  console.log('Re-checked fix.\\n\`\`\`json\\n' + JSON.stringify({
    decision: 'approve',
    summary: 'Prior blocker resolved.',
    findings: [{ id: 'F1', severity: 'blocker', blocking: true, resolved: true, location: 'lib.mjs:2', description: 'missing NaN guard' }],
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

  const invocations = fs
    .readFileSync(invocationsFile, 'utf8')
    .trim()
    .split('\n')
    .map((line) => JSON.parse(line));
  assert.equal(invocations.length, 2);
  assert.deepEqual(invocations[0], { round: 1, hasPriorBlocker: false });
  assert.deepEqual(invocations[1], { round: 2, hasPriorBlocker: true });

  const receipt = JSON.parse(fs.readFileSync(receiptFile, 'utf8'));
  assert.equal(receipt.rounds, 2);
  assert.equal(receipt.decision, 'approve');
  assert.equal(receipt.reviewer_model, 'gemini-3.1-pro');
  assert.equal(receipt.reviewer_family, 'gemini');

  const verifyRes = runCli(['verify-receipt', '--receipt', receiptFile, '--head-sha', headSha]);
  assert.equal(verifyRes.status, 0, verifyRes.stdout + verifyRes.stderr);
  assert.equal(JSON.parse(verifyRes.stdout).ok, true);
});

test('CLI review end-to-end: fails closed after round 2 cap without invoking round 3', (t) => {
  const { dir, headSha } = createTempRepo(t);
  const countFile = path.join(dir, 'count.txt');
  const receiptFile = path.join(dir, 'rejected-receipt.json');
  const runner = writeStubRunner(
    dir,
    'stub-always-reject.mjs',
    `import fs from 'node:fs';
const prev = fs.existsSync(${JSON.stringify(countFile)}) ? Number(fs.readFileSync(${JSON.stringify(countFile)}, 'utf8')) : 0;
fs.writeFileSync(${JSON.stringify(countFile)}, String(prev + 1));
console.log(JSON.stringify({
  decision: 'reject',
  summary: 'Still broken in round ' + process.env.ALAN_REVIEW_ROUND,
  findings: [{ id: 'F1', severity: 'blocker', blocking: true, location: 'lib.mjs:2', description: 'unresolved bug' }],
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
  assert.equal(fs.readFileSync(countFile, 'utf8'), '2', 'must never invoke round 3');

  const receipt = JSON.parse(fs.readFileSync(receiptFile, 'utf8'));
  assert.equal(receipt.rounds, 2);
  assert.equal(receipt.decision, 'reject');
  assert.equal(receipt.findings.length, 1);

  const verifyRes = runCli(['verify-receipt', '--receipt', receiptFile, '--head-sha', headSha]);
  assert.equal(verifyRes.status, 1, 'rejected receipt must never pass verify-receipt');
  const verifyPayload = JSON.parse(verifyRes.stdout);
  assert.equal(verifyPayload.ok, false);
  assert.ok(verifyPayload.errors.some((e) => e.includes('decision must be "approve"')));
});

test('CLI review fails closed when runner claims approve while keeping unresolved blockers', (t) => {
  const { dir } = createTempRepo(t);
  const receiptFile = path.join(dir, 'contradictory-receipt.json');
  const runner = writeStubRunner(
    dir,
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

  // 4. Exceeding round cap / invalid schema / unresolved blocker
  assert.equal(verifyBlindReviewReceipt({ ...validReceipt, rounds: 3 }, headSha).ok, false);
  assert.equal(verifyBlindReviewReceipt({ ...validReceipt, rounds: 0 }, headSha).ok, false);
  assert.equal(verifyBlindReviewReceipt({ ...validReceipt, schema_version: 2 }, headSha).ok, false);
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
