import { after, before, test } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { execFileSync, spawn, spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import {
  DEFAULT_DIFF_CONTEXT_LINES,
  DEFAULT_FALLBACK_ACCOUNT,
  DEFAULT_FALLBACK_MODEL,
  DEFAULT_FALLBACK_REASONING_EFFORT,
  DEFAULT_FLAGSHIP_REVIEWERS,
  DEFAULT_LLMFS_MAX_TOKENS,
  DEFAULT_PRIMARY_ACCOUNT,
  MAX_REVIEW_ROUNDS,
  SCHEMA_VERSION,
  VALID_ISOLATION_BACKENDS,
  buildBlindReviewPrompt,
  buildLlmFsReviewDoc,
  invokeLlmFsReview,
  isQuotaOrRateLimitError,
  loadFlagshipAllowlist,
  parseRunnerVerdict,
  resolveBlindReviewApSocketPath,
  resolveDefaultAccountForFamily,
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
const AMBIENT_SCRUB_PREFIXES = ['ALAN_BLIND_REVIEW_'];
const AMBIENT_SCRUB_KEYS = new Set(['ALAN_AP_SOCKET', 'ALAN_EVAL_AP_SOCKET']);
const CLEAN_ENV = Object.fromEntries(
  Object.entries(process.env).filter(
    ([key]) =>
      !key.startsWith('GIT_') &&
      !AMBIENT_SCRUB_PREFIXES.some((p) => key.startsWith(p)) &&
      !AMBIENT_SCRUB_KEYS.has(key),
  ),
);

const savedAmbientEnv = new Map();
before(() => {
  for (const key of Object.keys(process.env)) {
    if (AMBIENT_SCRUB_PREFIXES.some((p) => key.startsWith(p)) || AMBIENT_SCRUB_KEYS.has(key)) {
      savedAmbientEnv.set(key, process.env[key]);
      delete process.env[key];
    }
  }
});
after(() => {
  for (const [key, val] of savedAmbientEnv) {
    if (val === undefined) delete process.env[key];
    else process.env[key] = val;
  }
  savedAmbientEnv.clear();
});

function git(repo, ...args) {
  return execFileSync(
    'git',
    ['-C', repo, '-c', 'core.hooksPath=/dev/null', '-c', 'commit.gpgsign=false', ...args],
    { env: CLEAN_ENV, encoding: 'utf8' },
  ).trim();
}

function createTempDir(t, prefix) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), prefix));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  return dir;
}

function createTempRepo(t) {
  const dir = createTempDir(t, 'alan-blind-review-');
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

function runCliAsync(args, { env = CLEAN_ENV, cwd = process.cwd() } = {}) {
  return new Promise((resolve) => {
    const child = spawn(process.execPath, [SCRIPT_PATH, ...args], {
      env,
      cwd,
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    let stdout = '';
    let stderr = '';
    child.stdout.setEncoding('utf8').on('data', (d) => (stdout += d));
    child.stderr.setEncoding('utf8').on('data', (d) => (stderr += d));
    child.on('close', (status) => resolve({ status, stdout, stderr }));
  });
}

function startMockApLlmFsServer(t, sockPath, handlers) {
  const onGeneration = typeof handlers === 'function' ? handlers : handlers.onGeneration;
  const onClone = typeof handlers === 'object' ? handlers.onClone : null;
  const getAccountState = typeof handlers === 'object' ? handlers.getAccountState : null;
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
          if (request.names.length === 5 && (kind === 'info' || kind === 'cooldown')) {
            fidInfo.set(request.newfid, { kind, account, docSent: false });
            replyOk({ qids: [] });
            continue;
          }
          const encodedModel = request.names[5];
          const genId = kind === 'clone' ? null : request.names[6];
          if (kind === 'clone' && onClone) {
            const errCode = onClone({ account, encodedModel });
            if (errCode) {
              replyErr(errCode);
              continue;
            }
          }
          fidInfo.set(request.newfid, { kind, account, encodedModel, genId, eventsSent: false });
          replyOk({ qids: [] });
        } else if (request.op === 'open') {
          replyOk({ iounit: 65536 });
        } else if (request.op === 'write_v2') {
          const info = fidInfo.get(request.fid);
          const gen = generations.get(info.genId);
          gen.docChunks.push(Buffer.from(request.data));
          replyOk({ count: request.data.length });
        } else if (request.op === 'clunk') {
          const info = fidInfo.get(request.fid);
          if (info?.kind === 'data') {
            const gen = generations.get(info.genId);
            gen.doc = JSON.parse(Buffer.concat(gen.docChunks).toString('utf8'));
            const result = onGeneration({ account: info.account, encodedModel: info.encodedModel, doc: gen.doc });
            if (result && !Array.isArray(result) && result.apErr) {
              fidInfo.delete(request.fid);
              replyErr(result.apErr);
              continue;
            }
            gen.events = result;
          }
          fidInfo.delete(request.fid);
          replyOk({});
        } else if (request.op === 'read') {
          const info = fidInfo.get(request.fid);
          if (info.kind === 'info' || info.kind === 'cooldown') {
            if (!info.docSent) {
              info.docSent = true;
              const state = getAccountState ? getAccountState(info.account) : { enabled: true, cooldown: { active: false } };
              const doc =
                info.kind === 'info'
                  ? { version: 1, account: info.account, enabled: state?.enabled !== false }
                  : { version: 1, account: info.account, cooldown: state?.cooldown ?? { active: false } };
              replyOk({ data: [...Buffer.from(JSON.stringify(doc) + '\n', 'utf8')] });
            } else {
              replyOk({ data: [] });
            }
          } else if (info.kind === 'clone') {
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
    assert.ok(result.errors.some((e) => e.includes('same-family review forbidden')));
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
    assert.ok(result.errors.some((e) => e.includes('not in the flagship reviewer allowlist')));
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

test('selectFlagshipReviewer auto-selects calibrated heterogeneous flagship reviewers', () => {
  assert.ok(DEFAULT_FLAGSHIP_REVIEWERS.length >= 3);
  assert.equal(selectFlagshipReviewer({ builderModel: 'deepseek/deepseek-v4.1-flash' }).id, 'gpt-6.3-astra');
  assert.equal(selectFlagshipReviewer({ builderModel: 'gemini-4-neon' }).id, 'gpt-6.3-astra');
  assert.equal(selectFlagshipReviewer({ builderModel: 'gpt-6.3-astra' }).id, 'gemini-4-neon');
  assert.equal(selectFlagshipReviewer({ builderModel: 'gpt-6.2-sol' }).id, 'gemini-4-neon');
  assert.equal(selectFlagshipReviewer({ builderModel: 'claude-opus-4-6' }).id, 'gpt-6.3-astra');
  assert.equal(
    selectFlagshipReviewer({ builderModel: 'gpt-6.3-astra', preferredFamily: 'anthropic' }).family,
    'anthropic',
  );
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
  const dir = createTempDir(t, 'alan-allowlist-');
  const configPath = path.join(dir, 'allowlist.json');
  fs.writeFileSync(
    configPath,
    JSON.stringify({ reviewers: [{ id: 'acme-frontier-1', family: 'acme' }] }),
  );

  const extended = loadFlagshipAllowlist({ configPath, env: {} });
  assert.equal(resolveModelFamily('acme-frontier-1', extended), 'acme');
  assert.equal(
    validateReviewerPolicy({ builderModel: 'gemini-3.1-pro', reviewerModel: 'acme-frontier-1', allowlist: extended }).ok,
    true,
  );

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
    validateReviewerPolicy({ builderModel: 'gemini-3.1-pro', reviewerModel: 'gpt-6.3-astra', allowlist: replaced }).ok,
    false,
  );
  assert.throws(
    () => loadFlagshipAllowlist({ env: { ALAN_BLIND_REVIEW_ALLOWLIST: '{not-json' } }),
    /failed to parse ALAN_BLIND_REVIEW_ALLOWLIST/,
  );
});

// --- Prompt isolation, verdict parser & llmfs helpers ---

test('buildBlindReviewPrompt enforces :ro diff-only context and rejects builder chat history', () => {
  const prompt = buildBlindReviewPrompt({
    diff: 'diff --git a/a.rs b/a.rs\n+let x = 1;\n',
    goal: 'Fix mount boundary parsing',
    journeys: ['J2', 'J5'],
  });
  assert.match(prompt, /:ro/);
  assert.match(prompt, /Builder conversation history is withheld/);
  assert.match(prompt, /do NOT downgrade confirmed correctness, safety, or panic defects/i);
  assert.match(prompt, /J2 \(OS sandbox & mount confinement/);
  assert.match(prompt, /J5 \(Quartermaster/);
  assert.doesNotMatch(prompt, /- J1 \(Terminal boot/);

  assert.throws(
    () => buildBlindReviewPrompt({ diff: '+x', builderChatHistory: [{ role: 'user', content: 'secret' }] }),
    /must never be passed/,
  );
  assert.throws(() => buildBlindReviewPrompt({ diff: '+x', messages: ['chat'] }), /must never be passed/);
  assert.throws(() => buildBlindReviewPrompt({ diff: '   ' }), /non-empty unified diff/);
  assert.throws(() => buildBlindReviewPrompt({ diff: '+x', journeys: ['J99'] }), /unknown Golden User Journey/);
  assert.throws(() => buildBlindReviewPrompt({ diff: '+x', maxRounds: 3 }), /between 1 and 2/);
});

test('parseRunnerVerdict parses raw and fenced JSON and fails closed on invalid output', () => {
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

test('Engine A llmfs helpers calibrate defaults, strip tools, classify quota errors, and isolate socket env lookup', () => {
  assert.deepEqual([...VALID_ISOLATION_BACKENDS], ['llmfs-tool-free']);
  assert.equal(DEFAULT_PRIMARY_ACCOUNT, 'chatgpt-main');
  assert.equal(DEFAULT_FALLBACK_ACCOUNT, 'vertex-main');
  assert.equal(DEFAULT_FALLBACK_MODEL, 'gemini-4-neon');
  assert.equal(DEFAULT_FALLBACK_REASONING_EFFORT, 'medium');
  assert.equal(runBlindReviewAsync, runBlindReview);

  assert.equal(resolveDefaultAccountForFamily('openai'), 'chatgpt-main');
  assert.equal(resolveDefaultAccountForFamily('gemini'), 'vertex-main');
  assert.equal(resolveDefaultAccountForFamily('anthropic'), null);

  assert.equal(resolveLlmFsReasoningEffort('gpt-6.3-astra'), 'high');
  assert.equal(resolveLlmFsReasoningEffort('openai/gpt-6.3-astra'), 'high');
  assert.equal(resolveLlmFsReasoningEffort('gemini-4-neon'), 'medium');
  assert.equal(resolveLlmFsReasoningEffort('vertex/gemini-4-neon'), 'medium');
  assert.equal(resolveLlmFsReasoningEffort('gemini-4-neon', 'low'), 'low');
  assert.equal(resolveLlmFsReasoningEffort('claude-opus-4-6'), null);
  assert.equal(resolveLlmFsReasoningEffort('claude-opus-4-6', 'HIGH'), 'high');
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
  assert.equal(
    resolveBlindReviewApSocketPath(
      undefined,
      { ALAN_EVAL_AP_SOCKET: '/tmp/eval-only.sock', XDG_RUNTIME_DIR: '/tmp/xdg-rt' },
      'linux',
      501,
    ),
    path.join('/tmp/xdg-rt', 'alan', 'run', 'namespace.ap.sock'),
  );

  // Explicit quota/rate-limit classification (ambiguous refusals require /mnt/llm account state confirmation).
  assert.equal(isQuotaOrRateLimitError(Object.assign(new Error('429'), { transientStatus: 429 })), true);
  assert.equal(isQuotaOrRateLimitError(new Error('blind review llmfs generation failed: stream_error:rate_limit')), true);
  assert.equal(isQuotaOrRateLimitError(new Error('blind review llmfs generation failed: stream_error:usage_limit')), true);
  assert.equal(isQuotaOrRateLimitError(new Error('blind review llmfs generation failed: stream_error:credit_exhausted')), true);
  assert.equal(isQuotaOrRateLimitError(new Error('HTTP 429 Too Many Requests')), true);

  assert.equal(isQuotaOrRateLimitError(Object.assign(new Error('blind review llmfs generation failed: llmfs generation rejected'), { llmfsRefusal: true })), false);
  assert.equal(isQuotaOrRateLimitError(new Error('blind review llmfs generation failed: llmfs generation rejected')), false);
  assert.equal(isQuotaOrRateLimitError(Object.assign(new Error('aP error: no_access'), { apCode: 'no_access' })), false);
  assert.equal(isQuotaOrRateLimitError(Object.assign(new Error('aP error: NoAccess'), { apCode: 'NoAccess' })), false);
  assert.equal(isQuotaOrRateLimitError(new Error('blind review llmfs generation failed: stream_error:authentication')), false);
  assert.equal(isQuotaOrRateLimitError(new Error('blind review llmfs generation failed: stream_error:bad_request')), false);
  assert.equal(isQuotaOrRateLimitError(new Error('blind review llmfs generation failed: stream_error:context_length_exceeded')), false);
  assert.equal(isQuotaOrRateLimitError(Object.assign(new Error('aP error: NotFound'), { apCode: 'NotFound' })), false);
  assert.equal(isQuotaOrRateLimitError(Object.assign(new Error('connect ENOENT'), { code: 'ENOENT' })), false);
  assert.equal(isQuotaOrRateLimitError(Object.assign(new Error('llmfs generation timed out'), { name: 'TimeoutError' })), false);
  assert.equal(isQuotaOrRateLimitError(new Error('blind review llmfs generation incomplete (finish_reason=length)')), false);
  assert.equal(isQuotaOrRateLimitError(new Error('runner output did not contain a valid JSON verdict object')), false);

  const doc = buildLlmFsReviewDoc({ prompt: 'diff --git a/x b/x\n+1', reviewerModel: 'gpt-6.3-astra' });
  assert.equal(doc.version, 2);
  assert.equal('tools' in doc, false, 'tool-free llmfs request must never include tools');
  assert.equal(doc.max_tokens, DEFAULT_LLMFS_MAX_TOKENS);
  assert.deepEqual(doc.reasoning, { effort: 'high' });
  assert.equal(doc.messages.length, 1);
  assert.equal(doc.messages[0].role, 'user');
  assert.match(doc.system, /zero tools/i);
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

// --- CLI check-policy, dry-run defaults, git boundaries & retired Engine B flags ---

test('CLI check-policy accepts valid heterogeneous flagship and fails closed on same-family or non-flagship', () => {
  const ok = runCli(['check-policy', '--builder-model', 'gemini-3.1-pro', '--reviewer-model', 'gpt-6.3-astra']);
  assert.equal(ok.status, 0, ok.stdout + ok.stderr);
  assert.equal(JSON.parse(ok.stdout).ok, true);

  const sameFamily = runCli(['check-policy', '--builder-model', 'gpt-5.3-codex', '--reviewer-model', 'gpt-6.3-astra']);
  assert.equal(sameFamily.status, 1);
  assert.equal(JSON.parse(sameFamily.stdout).ok, false);

  const downgraded = runCli(['check-policy', '--builder-model', 'gemini-2.5-flash', '--reviewer-model', 'gpt-6.2-sol']);
  assert.equal(downgraded.status, 1);
  assert.equal(JSON.parse(downgraded.stdout).reviewer_flagship, false);
});

test('CLI review --dry-run resolves Engine A defaults, fallback eligibility, max-rounds cap, and rejects Engine B flags', (t) => {
  const { dir, baseSha, headSha } = createTempRepo(t);

  // 1. DeepSeek builder -> default chatgpt-main/gpt-6.3-astra@high + eligible vertex-main/gemini-4-neon@medium fallback.
  const deepseekDry = runCli([
    'review', '--repo', dir, '--base', 'main', '--head', 'feat/change',
    '--builder-model', 'deepseek/deepseek-v4.1-flash', '--journeys', 'J1,J2', '--dry-run',
  ]);
  assert.equal(deepseekDry.status, 0, deepseekDry.stdout + deepseekDry.stderr);
  const ds = JSON.parse(deepseekDry.stdout);
  assert.equal(ds.dry_run, true);
  assert.equal(ds.base_sha, baseSha);
  assert.equal(ds.head_sha, headSha);
  assert.equal(ds.policy.reviewer_model, 'gpt-6.3-astra');
  assert.equal(ds.llmfs.account, 'chatgpt-main');
  assert.equal(ds.llmfs.model, 'gpt-6.3-astra');
  assert.equal(ds.llmfs.reasoning_effort, 'high');
  assert.deepEqual(ds.llmfs.fallback, {
    account: 'vertex-main',
    model: 'gemini-4-neon',
    reasoning_effort: 'medium',
    eligible: true,
  });
  assert.match(ds.prompt_preview, /Number\(a\) \+ Number\(b\)/);

  // 2. OpenAI builder -> default vertex-main/gemini-4-neon@medium + no default fallback.
  const openaiDry = runCli([
    'review', '--repo', dir, '--base', 'main', '--head', 'feat/change',
    '--builder-model', 'gpt-6.3-astra', '--dry-run',
  ]);
  assert.equal(openaiDry.status, 0, openaiDry.stdout + openaiDry.stderr);
  const oa = JSON.parse(openaiDry.stdout);
  assert.equal(oa.policy.reviewer_model, 'gemini-4-neon');
  assert.equal(oa.llmfs.account, 'vertex-main');
  assert.equal(oa.llmfs.reasoning_effort, 'medium');
  assert.equal(oa.llmfs.fallback, null);

  // 3. Gemini builder -> primary chatgpt-main/gpt-6.3-astra@high, default vertex-main fallback marked ineligible (no self-review).
  const geminiDry = runCli([
    'review', '--repo', dir, '--base', 'main', '--head', 'feat/change',
    '--builder-model', 'gemini-3.8-flash', '--dry-run',
  ]);
  assert.equal(geminiDry.status, 0, geminiDry.stdout + geminiDry.stderr);
  const gm = JSON.parse(geminiDry.stdout);
  assert.equal(gm.llmfs.account, 'chatgpt-main');
  assert.equal(gm.llmfs.fallback.account, 'vertex-main');
  assert.equal(gm.llmfs.fallback.eligible, false);
  assert.match(gm.llmfs.fallback.reason, /same-family review forbidden/);

  // 4. --fallback-account "" disables fallback cleanly.
  const disabledDry = runCli([
    'review', '--repo', dir, '--base', 'main', '--head', 'feat/change',
    '--builder-model', 'deepseek/deepseek-v4.1-flash', '--fallback-account', '', '--dry-run',
  ]);
  assert.equal(disabledDry.status, 0, disabledDry.stdout + disabledDry.stderr);
  assert.equal(JSON.parse(disabledDry.stdout).llmfs.fallback, null);

  // 5. --max-rounds > 2 fails closed.
  const tooMany = runCli([
    'review', '--repo', dir, '--base', 'main', '--head', 'feat/change',
    '--builder-model', 'gemini-3.1-pro', '--max-rounds', '3', '--dry-run',
  ]);
  assert.notEqual(tooMany.status, 0);
  assert.match(tooMany.stderr, /between 1 and 2/);

  // 6. Retired Engine B CLI flags fail closed.
  for (const retiredFlag of [['--runner', 'codex exec'], ['--grant-ro', '/tmp'], ['--pass-env', 'FOO'], ['--allow-network']]) {
    const res = runCli([
      'review', '--repo', dir, '--base', 'main', '--head', 'feat/change',
      '--builder-model', 'deepseek/deepseek-v4.1-flash', ...retiredFlag, '--dry-run',
    ]);
    assert.notEqual(res.status, 0, `retired Engine B flag ${retiredFlag[0]} must be rejected`);
  }
});

test('git hook env isolation, merge-base diffing, and -U8 context lines work fail-closed', (t) => {
  const { dir, baseSha: forkSha, headSha } = createTempRepo(t);
  const sentinel = createTempRepo(t);

  // 1. Poisoned GIT_* env overrides cannot redirect git reads.
  const poisonedRes = runCli(
    ['review', '--repo', dir, '--base', 'main', '--head', 'feat/change', '--builder-model', 'gemini-3.1-pro', '--dry-run'],
    {
      env: {
        ...CLEAN_ENV,
        GIT_DIR: path.join(sentinel.dir, '.git'),
        GIT_WORK_TREE: sentinel.dir,
        GIT_INDEX_FILE: path.join(sentinel.dir, '.git', 'index'),
        GIT_COMMON_DIR: path.join(sentinel.dir, '.git'),
        GIT_PREFIX: 'nested/',
      },
    },
  );
  assert.equal(poisonedRes.status, 0, poisonedRes.stdout + poisonedRes.stderr);
  assert.equal(JSON.parse(poisonedRes.stdout).head_sha, headSha);

  // 2. Diverged main: diff is strictly merge-base..head, never reversing unrelated landings on main.
  git(dir, 'checkout', '-q', 'main');
  fs.writeFileSync(path.join(dir, 'main_only.mjs'), 'export const MAIN_LANDED = 42;\n');
  git(dir, 'add', 'main_only.mjs');
  git(dir, 'commit', '-qm', 'feat: unrelated parallel landing on main');
  const mainTip = git(dir, 'rev-parse', 'HEAD');

  const diverged = runCli([
    'review', '--repo', dir, '--base', 'main', '--head', 'feat/change',
    '--builder-model', 'gemini-3.1-pro', '--dry-run',
  ]);
  assert.equal(diverged.status, 0, diverged.stdout + diverged.stderr);
  const preview = JSON.parse(diverged.stdout);
  assert.equal(preview.base_sha, forkSha);
  assert.equal(preview.merge_base, forkSha);
  assert.doesNotMatch(preview.prompt_preview, /MAIN_LANDED/);

  // 3. Base ahead of head fails closed on empty diff; orphan branch fails closed.
  const emptyAhead = runCli([
    'review', '--repo', dir, '--base', mainTip, '--head', forkSha,
    '--builder-model', 'gemini-3.1-pro', '--dry-run',
  ]);
  assert.notEqual(emptyAhead.status, 0);
  assert.match(emptyAhead.stderr, /empty diff between merge-base/);

  git(dir, 'checkout', '-q', '--orphan', 'orphan-branch');
  git(dir, 'rm', '-rfq', '.');
  fs.writeFileSync(path.join(dir, 'orphan.txt'), 'unrelated\n');
  git(dir, 'add', 'orphan.txt');
  git(dir, 'commit', '-qm', 'orphan root');
  const unrelated = runCli([
    'review', '--repo', dir, '--base', 'main', '--head', 'orphan-branch',
    '--builder-model', 'gemini-3.1-pro', '--dry-run',
  ]);
  assert.notEqual(unrelated.status, 0);

  // 4. -U8 context lines expose surrounding state in :ro diff.
  assert.equal(DEFAULT_DIFF_CONTEXT_LINES, 8);
  const u8Dir = createTempDir(t, 'alan-blind-u8-');
  git(u8Dir, 'init', '-q', '-b', 'main');
  git(u8Dir, 'config', 'user.email', 'test@alan.local');
  git(u8Dir, 'config', 'user.name', 'Test Builder');
  const lines = [
    'const SHARED_LOCK_CTX_LINE_1 = "lock_setup";',
    ...Array.from({ length: 7 }, (_, i) => `const CTX_${i + 2} = ${i + 2};`),
    'const TARGET_LINE = "before";',
    ...Array.from({ length: 7 }, (_, i) => `const AFTER_${i + 1} = ${i + 1};`),
    'const AFTER_8_CTX = "after_eight";',
  ];
  fs.writeFileSync(path.join(u8Dir, 'context.mjs'), lines.join('\n') + '\n');
  git(u8Dir, 'add', '.');
  git(u8Dir, 'commit', '-qm', 'base');
  git(u8Dir, 'checkout', '-qb', 'feat/u8');
  lines[8] = 'const TARGET_LINE = "after";';
  fs.writeFileSync(path.join(u8Dir, 'context.mjs'), lines.join('\n') + '\n');
  git(u8Dir, 'add', '.');
  git(u8Dir, 'commit', '-qm', 'update target');

  const u8Res = runCli([
    'review', '--repo', u8Dir, '--base', 'main', '--head', 'feat/u8',
    '--builder-model', 'deepseek/deepseek-v4.1-flash', '--dry-run',
  ]);
  assert.equal(u8Res.status, 0, u8Res.stdout + u8Res.stderr);
  const u8Preview = JSON.parse(u8Res.stdout).prompt_preview;
  assert.match(u8Preview, /SHARED_LOCK_CTX_LINE_1/);
  assert.match(u8Preview, /AFTER_8_CTX/);
});

// --- End-to-end Engine A over real Unix aP socket ---

test('Engine A /mnt/llm review works end-to-end over real Unix aP socket (R1 approve, R1->R2 loop, round cap, contradictory blockers, OpenRouter prefix, just wrapper)', async (t) => {
  const { dir, baseSha, headSha } = createTempRepo(t);
  const sockDir = createTempDir(t, 'ap-');
  const sockPath = path.join(sockDir, 's.sock');
  const outDir = createTempDir(t, 'alan-llmfs-out-');

  const seenRequests = [];
  let mode = 'approve-r1';
  await startMockApLlmFsServer(t, sockPath, ({ account, encodedModel, doc }) => {
    seenRequests.push({ account, encodedModel, doc });
    if (mode === 'approve-r1') {
      return [
        {
          text: '```json\n' + JSON.stringify({ decision: 'approve', summary: 'Clean change.', findings: [] }) + '\n```',
          finish_reason: 'STOP',
        },
        { done: true, usage: { prompt_tokens: 420, completion_tokens: 45 } },
      ];
    }
    if (mode === 'reject-then-approve') {
      if (seenRequests.length === 1) {
        return [
          {
            text: JSON.stringify({
              decision: 'reject',
              summary: 'Missing NaN guard.',
              findings: [{ id: 'F1', severity: 'blocker', blocking: true, location: 'lib.mjs:2', description: 'missing NaN check' }],
            }),
            finish_reason: 'STOP',
          },
          { done: true },
        ];
      }
      assert.match(doc.messages[0].content, /missing NaN check/);
      return [
        {
          text: JSON.stringify({
            decision: 'approve',
            summary: 'Resolved.',
            findings: [{ id: 'F1', severity: 'blocker', blocking: true, resolved: true, description: 'missing NaN check' }],
          }),
          finish_reason: 'STOP',
        },
        { done: true },
      ];
    }
    if (mode === 'always-reject') {
      assert.ok(seenRequests.length <= 2, 'round 3 must never be invoked');
      return [
        {
          text: JSON.stringify({
            decision: 'reject',
            summary: `Still broken R${seenRequests.length}`,
            findings: [{ id: `F${seenRequests.length}`, severity: 'blocker', blocking: true, description: 'unresolved bug' }],
          }),
          finish_reason: 'STOP',
        },
        { done: true },
      ];
    }
    if (mode === 'approve-with-blocker') {
      return [
        {
          text: JSON.stringify({
            decision: 'approve',
            summary: 'Approved despite blocker',
            findings: [{ id: 'F1', severity: 'blocker', blocking: true, description: 'still panics' }],
          }),
          finish_reason: 'STOP',
        },
        { done: true },
      ];
    }
    throw new Error(`unexpected test mode: ${mode}`);
  });

  // 1. Default zero-config approve R1: deepseek builder -> chatgpt-main / gpt-6.3-astra@high.
  const r1Path = path.join(outDir, 'r1.json');
  const r1 = await runCliAsync([
    'review', '--repo', dir, '--base', 'main', '--head', 'feat/change',
    '--builder-model', 'deepseek/deepseek-v4.1-flash', '--ap-socket', sockPath, '--receipt-out', r1Path,
  ]);
  assert.equal(r1.status, 0, r1.stdout + r1.stderr);
  const receipt1 = JSON.parse(fs.readFileSync(r1Path, 'utf8'));
  assert.equal(receipt1.base_sha, baseSha);
  assert.equal(receipt1.head_sha, headSha);
  assert.equal(receipt1.reviewer_model, 'gpt-6.3-astra');
  assert.equal(receipt1.reviewer_family, 'openai');
  assert.equal(receipt1.reviewer_flagship, true);
  assert.deepEqual(receipt1.isolation, { mode: 'ro', backend: 'llmfs-tool-free' });
  assert.equal(receipt1.rounds, 1);
  assert.equal(receipt1.decision, 'approve');
  assert.equal('fallback' in receipt1, false);
  assert.equal(seenRequests[0].account, 'chatgpt-main');
  assert.equal(seenRequests[0].encodedModel, 'gpt-6.3-astra');
  assert.deepEqual(seenRequests[0].doc.reasoning, { effort: 'high' });
  assert.equal('tools' in seenRequests[0].doc, false);
  const verify1 = runCli(['verify-receipt', '--receipt', r1Path, '--head-sha', headSha]);
  assert.equal(verify1.status, 0, verify1.stdout + verify1.stderr);

  // 2. Reject R1 -> Approve R2 for OpenAI builder (auto-routes to vertex-main / gemini-4-neon@medium).
  seenRequests.length = 0;
  mode = 'reject-then-approve';
  const r2Path = path.join(outDir, 'r2.json');
  const r2 = await runBlindReview({
    repo: dir, base: 'main', head: 'feat/change', builderModel: 'gpt-6.3-astra',
    apSocket: sockPath, maxRounds: 2, receiptOut: r2Path, env: CLEAN_ENV,
  });
  assert.equal(r2.ok, true);
  assert.equal(r2.receipt.rounds, 2);
  assert.equal(r2.receipt.reviewer_model, 'gemini-4-neon');
  assert.equal(seenRequests.length, 2);
  assert.equal(seenRequests[0].account, 'vertex-main');
  assert.deepEqual(seenRequests[0].doc.reasoning, { effort: 'medium' });
  assert.equal(verifyBlindReviewReceipt(r2.receipt, headSha).ok, true);

  // 3. Round 2 cap fails closed without invoking round 3, and verify-receipt rejects it.
  seenRequests.length = 0;
  mode = 'always-reject';
  const capPath = path.join(outDir, 'cap.json');
  const capRes = await runCliAsync([
    'review', '--repo', dir, '--base', 'main', '--head', 'feat/change',
    '--builder-model', 'gpt-6.3-astra', '--ap-socket', sockPath, '--max-rounds', '2', '--receipt-out', capPath,
  ]);
  assert.equal(capRes.status, 1);
  assert.equal(seenRequests.length, 2);
  const capReceipt = JSON.parse(fs.readFileSync(capPath, 'utf8'));
  assert.equal(capReceipt.rounds, 2);
  assert.equal(capReceipt.decision, 'reject');
  assert.equal(capReceipt.findings[0].id, 'F2');
  assert.equal(verifyBlindReviewReceipt(capReceipt, headSha).ok, false);

  // 4. Contradictory approve + unresolved blocker fails closed as decision: "reject".
  seenRequests.length = 0;
  mode = 'approve-with-blocker';
  const contraPath = path.join(outDir, 'contra.json');
  const contraRes = await runCliAsync([
    'review', '--repo', dir, '--base', 'main', '--head', 'feat/change',
    '--builder-model', 'gpt-6.3-astra', '--ap-socket', sockPath, '--max-rounds', '1', '--receipt-out', contraPath,
  ]);
  assert.equal(contraRes.status, 1);
  assert.equal(JSON.parse(fs.readFileSync(contraPath, 'utf8')).decision, 'reject');

  // 5. OpenRouter prefixed model preserves provider prefix on wire while storing canonical model in receipt.
  seenRequests.length = 0;
  mode = 'approve-r1';
  const orPath = path.join(outDir, 'openrouter.json');
  const orRes = await runCliAsync([
    'review', '--repo', dir, '--base', 'main', '--head', 'feat/change',
    '--builder-model', 'gpt-6.3-astra', '--reviewer-model', 'anthropic/claude-opus-4-6',
    '--account', 'openrouter-main', '--ap-socket', sockPath, '--receipt-out', orPath,
  ]);
  assert.equal(orRes.status, 0, orRes.stdout + orRes.stderr);
  assert.equal(seenRequests[0].account, 'openrouter-main');
  assert.equal(seenRequests[0].encodedModel, 'anthropic%2Fclaude-opus-4-6');
  const orReceipt = JSON.parse(fs.readFileSync(orPath, 'utf8'));
  assert.equal(orReceipt.reviewer_model, 'claude-opus-4-6');
  assert.equal(orReceipt.reviewer_family, 'anthropic');
  assert.equal(verifyBlindReviewReceipt(orReceipt, headSha).ok, true);

  // 6. Policy violation rejects before any aP call.
  const beforePolicy = seenRequests.length;
  const sameFam = await runCliAsync([
    'review', '--repo', dir, '--base', 'main', '--head', 'feat/change',
    '--builder-model', 'gemini-3.8-flash', '--reviewer-model', 'gemini-4-neon',
    '--account', 'vertex-main', '--ap-socket', sockPath,
  ]);
  assert.equal(sameFam.status, 1);
  assert.equal(seenRequests.length, beforePolicy);

  // 7. `just blind-review` preserves multiword --goal and spaced --receipt-out path.
  const justProbe = spawnSync('just', ['--version'], { env: CLEAN_ENV, encoding: 'utf8' });
  if (!justProbe.error && justProbe.status === 0) {
    seenRequests.length = 0;
    const repoRoot = fileURLToPath(new URL('../', import.meta.url));
    const spacedReceipt = path.join(outDir, 'receipt with space.json');
    const justRes = await new Promise((resolve) => {
      const child = spawn(
        'just',
        [
          'blind-review', 'review', '--repo', dir, '--base', 'main', '--head', 'feat/change',
          '--builder-model', 'deepseek/deepseek-v4.1-flash', '--goal', 'Preserve multiword goal text',
          '--ap-socket', sockPath, '--receipt-out', spacedReceipt,
        ],
        { cwd: repoRoot, env: CLEAN_ENV, stdio: ['ignore', 'pipe', 'pipe'] },
      );
      let stdout = '';
      let stderr = '';
      child.stdout.setEncoding('utf8').on('data', (d) => (stdout += d));
      child.stderr.setEncoding('utf8').on('data', (d) => (stderr += d));
      child.on('close', (status) => resolve({ status, stdout, stderr }));
    });
    assert.equal(justRes.status, 0, justRes.stdout + justRes.stderr);
    assert.match(seenRequests[0].doc.messages[0].content, /Preserve multiword goal text/);
    assert.equal(JSON.parse(fs.readFileSync(spacedReceipt, 'utf8')).head_sha, headSha);
  }
});

// --- Quota / 429 / cooldown-only fallback & fail-closed guardrails ---

test('Quota/429/cooldown fallback routes chatgpt-main -> vertex-main and records actual reviewer in receipt', async (t) => {
  const { dir, headSha } = createTempRepo(t);
  const sockDir = createTempDir(t, 'ap-fb-');
  const sockPath = path.join(sockDir, 's.sock');
  const outDir = createTempDir(t, 'alan-fb-out-');

  const seen = [];
  let chatgptBehavior = 'rate_limit';
  let cloneErr = null;
  let chatgptAccountState = { enabled: true, cooldown: { active: false } };
  await startMockApLlmFsServer(t, sockPath, {
    getAccountState: (account) => (account === 'chatgpt-main' ? chatgptAccountState : { enabled: true, cooldown: { active: false } }),
    onClone: ({ account, encodedModel }) => {
      if (account === 'chatgpt-main' && cloneErr) {
        seen.push({ phase: 'clone', account, encodedModel, err: cloneErr });
        return cloneErr;
      }
      return null;
    },
    onGeneration: ({ account, encodedModel, doc }) => {
      seen.push({ phase: 'gen', account, encodedModel, reasoning: doc.reasoning, prompt: doc.messages[0].content });
      if (account === 'chatgpt-main') {
        if (chatgptBehavior === 'rate_limit') return [{ error: 'stream_error:rate_limit' }];
        if (chatgptBehavior === 'usage_limit') return [{ error: 'stream_error:usage_limit' }];
        if (chatgptBehavior === 'credit_exhausted') return [{ error: 'stream_error:credit_exhausted' }];
        if (chatgptBehavior === 'rejected') return [{ rejected: true }];
        if (chatgptBehavior === 'r1-reject-r2-429') {
          const calls = seen.filter((s) => s.account === 'chatgpt-main').length;
          if (calls === 1) {
            return [
              {
                text: JSON.stringify({
                  decision: 'reject',
                  summary: 'Need guard',
                  findings: [{ id: 'F1', severity: 'blocker', blocking: true, description: 'guard missing' }],
                }),
                finish_reason: 'STOP',
              },
              { done: true },
            ];
          }
          return [{ error: 'stream_error:rate_limit' }];
        }
      }
      return [
        { text: JSON.stringify({ decision: 'approve', summary: `Approved by ${account}/${encodedModel}`, findings: [] }), finish_reason: 'STOP' },
        { done: true },
      ];
    },
  });

  // 1. Explicit stream quota errors and confirmed active quota cooldowns succeed via vertex-main (gemini-4-neon@medium).
  for (const [label, setup] of [
    ['stream_error:rate_limit', () => { cloneErr = null; chatgptBehavior = 'rate_limit'; chatgptAccountState = { enabled: true, cooldown: { active: false } }; }],
    ['stream_error:usage_limit', () => { cloneErr = null; chatgptBehavior = 'usage_limit'; chatgptAccountState = { enabled: true, cooldown: { active: false } }; }],
    ['stream_error:credit_exhausted', () => { cloneErr = null; chatgptBehavior = 'credit_exhausted'; chatgptAccountState = { enabled: true, cooldown: { active: false } }; }],
    ['ev.rejected + confirmed quota_window_exhausted cooldown', () => { cloneErr = null; chatgptBehavior = 'rejected'; chatgptAccountState = { enabled: true, cooldown: { active: true, kind: 'quota_window_exhausted', reason: 'stream_error:usage_limit' } }; }],
    ['aP no_access + confirmed rate_limited cooldown', () => { cloneErr = 'no_access'; chatgptBehavior = 'rate_limit'; chatgptAccountState = { enabled: true, cooldown: { active: true, kind: 'rate_limited', reason: 'stream_error:rate_limit' } }; }],
    ['aP no_access + confirmed credit_exhausted cooldown', () => { cloneErr = 'no_access'; chatgptBehavior = 'rate_limit'; chatgptAccountState = { enabled: true, cooldown: { active: true, kind: 'credit_exhausted', reason: 'stream_error:credit_exhausted' } }; }],
  ]) {
    seen.length = 0;
    setup();
    const receiptPath = path.join(outDir, `fb-${label.replace(/[^a-z0-9]+/gi, '_')}.json`);
    const res = await runCliAsync([
      'review', '--repo', dir, '--base', 'main', '--head', 'feat/change',
      '--builder-model', 'deepseek/deepseek-v4.1-flash', '--ap-socket', sockPath, '--receipt-out', receiptPath,
    ]);
    assert.equal(res.status, 0, `${label}: ${res.stdout + res.stderr}`);
    const receipt = JSON.parse(fs.readFileSync(receiptPath, 'utf8'));
    assert.equal(receipt.decision, 'approve', label);
    assert.equal(receipt.reviewer_model, 'gemini-4-neon', label);
    assert.equal(receipt.reviewer_family, 'gemini', label);
    assert.equal(receipt.reviewer_flagship, true, label);
    assert.deepEqual(receipt.isolation, { mode: 'ro', backend: 'llmfs-tool-free' }, label);
    assert.equal(receipt.fallback?.used, true, label);
    assert.equal(receipt.fallback?.from_account, 'chatgpt-main', label);
    assert.equal(receipt.fallback?.from_model, 'gpt-6.3-astra', label);
    assert.equal(receipt.fallback?.to_account, 'vertex-main', label);
    assert.equal(receipt.fallback?.to_model, 'gemini-4-neon', label);
    assert.equal(verifyBlindReviewReceipt(receipt, headSha).ok, true, label);
    assert.equal(seen.length, 2, label);
    assert.equal(seen[0].account, 'chatgpt-main', label);
    assert.equal(seen[1].account, 'vertex-main', label);
    assert.equal(seen[1].encodedModel, 'gemini-4-neon', label);
    assert.deepEqual(seen[1].reasoning, { effort: 'medium' }, label);
  }

  // 2. Round 2 quota hit after round 1 reject falls back with prior-blocker context and records rounds=2.
  seen.length = 0;
  cloneErr = null;
  chatgptBehavior = 'r1-reject-r2-429';
  const r2Fb = await runBlindReview({
    repo: dir, base: 'main', head: 'feat/change', builderModel: 'deepseek/deepseek-v4.1-flash',
    apSocket: sockPath, maxRounds: 2, env: CLEAN_ENV,
  });
  assert.equal(r2Fb.ok, true);
  assert.equal(r2Fb.receipt.rounds, 2);
  assert.equal(r2Fb.receipt.reviewer_model, 'gemini-4-neon');
  assert.equal(r2Fb.receipt.fallback?.used, true);
  assert.match(seen.at(-1).prompt, /guard missing/);
  assert.equal(verifyBlindReviewReceipt(r2Fb.receipt, headSha).ok, true);

  // 3. Custom heterogeneous fallback for Gemini builder (chatgpt-main -> openrouter-main/anthropic/claude-opus-4-6).
  seen.length = 0;
  cloneErr = null;
  chatgptBehavior = 'rate_limit';
  const customFb = await runCliAsync([
    'review', '--repo', dir, '--base', 'main', '--head', 'feat/change',
    '--builder-model', 'gemini-3.8-flash',
    '--fallback-account', 'openrouter-main',
    '--fallback-model', 'anthropic/claude-opus-4-6',
    '--ap-socket', sockPath,
  ]);
  assert.equal(customFb.status, 0, customFb.stdout + customFb.stderr);
  const customReceipt = JSON.parse(customFb.stdout);
  assert.equal(customReceipt.reviewer_model, 'claude-opus-4-6');
  assert.equal(customReceipt.reviewer_family, 'anthropic');
  assert.equal(customReceipt.fallback?.to_account, 'openrouter-main');
  assert.equal(customReceipt.fallback?.to_model, 'anthropic/claude-opus-4-6');
  assert.equal(seen[1].encodedModel, 'anthropic%2Fclaude-opus-4-6');
  assert.equal(verifyBlindReviewReceipt(customReceipt, headSha).ok, true);
});

test('Fallback guardrails fail closed: NEVER fallback on reject/parse/non-stop/auth/NotFound, NEVER self-review, honor disable & flagship checks', async (t) => {
  const { dir } = createTempRepo(t);
  const sockDir = createTempDir(t, 'ap-guard-');
  const sockPath = path.join(sockDir, 's.sock');

  const seen = [];
  let behavior = 'rate_limit';
  let cloneErr = null;
  let chatgptAccountState = { enabled: true, cooldown: { active: false } };
  await startMockApLlmFsServer(t, sockPath, {
    getAccountState: (account) => (account === 'chatgpt-main' ? chatgptAccountState : { enabled: true, cooldown: { active: false } }),
    onClone: ({ account }) => {
      if (account === 'chatgpt-main' && cloneErr) {
        seen.push({ phase: 'clone', account, err: cloneErr });
        return cloneErr;
      }
      return null;
    },
    onGeneration: ({ account, encodedModel }) => {
      seen.push({ phase: 'gen', account, encodedModel });
      if (account !== 'chatgpt-main') {
        throw new Error(`fallback account ${account} must NEVER have been called`);
      }
      if (behavior === 'rate_limit') return [{ error: 'stream_error:rate_limit' }];
      if (behavior === 'rejected') return [{ rejected: true }];
      if (behavior === 'reject-verdict') {
        return [
          {
            text: JSON.stringify({
              decision: 'reject',
              summary: 'Genuine bug',
              findings: [{ id: 'F1', severity: 'blocker', blocking: true, description: 'real defect' }],
            }),
            finish_reason: 'STOP',
          },
          { done: true },
        ];
      }
      if (behavior === 'bad-json') return [{ text: 'not valid json even mentioning 429 rate limit', finish_reason: 'STOP' }, { done: true }];
      if (behavior === 'max-tokens') return [{ text: '{"decision":"approve","findings":[]}', finish_reason: 'MAX_TOKENS' }, { done: true }];
      if (behavior === 'auth-error') return [{ error: 'stream_error:authentication' }];
      return [{ error: 'stream_error:bad_request' }];
    },
  });

  // 1. NEVER fallback on genuine reject, malformed JSON, MAX_TOKENS, auth error, NotFound,
  // validation/schema `rejected`, disabled/revoked account, or non-quota (`auth_failed`/`upstream_unavailable`) cooldown.
  for (const [label, b, cErr, acctState, expectedExit] of [
    ['genuine reject', 'reject-verdict', null, { enabled: true, cooldown: { active: false } }, 1],
    ['bad JSON', 'bad-json', null, { enabled: true, cooldown: { active: false } }, 2],
    ['finish_reason=MAX_TOKENS', 'max-tokens', null, { enabled: true, cooldown: { active: false } }, 2],
    ['stream_error:authentication', 'auth-error', null, { enabled: true, cooldown: { active: false } }, 2],
    ['aP NotFound', 'rate_limit', 'NotFound', { enabled: true, cooldown: { active: false } }, 2],
    ['validation rejected without cooldown', 'rejected', null, { enabled: true, cooldown: { active: false } }, 2],
    ['disabled account no_access (even with cooldown)', 'rate_limit', 'no_access', { enabled: false, cooldown: { active: true, kind: 'rate_limited' } }, 2],
    ['disabled account rejected', 'rejected', null, { enabled: false, cooldown: { active: false } }, 2],
    ['auth_failed cooldown no_access', 'rate_limit', 'no_access', { enabled: true, cooldown: { active: true, kind: 'auth_failed', reason: 'stream_error:authentication' } }, 2],
    ['upstream_unavailable cooldown no_access', 'rate_limit', 'no_access', { enabled: true, cooldown: { active: true, kind: 'upstream_unavailable', reason: 'stream_error:unavailable' } }, 2],
  ]) {
    seen.length = 0;
    behavior = b;
    cloneErr = cErr;
    chatgptAccountState = acctState;
    const res = await runCliAsync([
      'review', '--repo', dir, '--base', 'main', '--head', 'feat/change',
      '--builder-model', 'deepseek/deepseek-v4.1-flash', '--max-rounds', '1', '--ap-socket', sockPath,
    ]);
    assert.equal(res.status, expectedExit, `${label}: ${res.stdout + res.stderr}`);
    assert.equal(seen.length, 1, `${label}: must call primary once and NEVER invoke fallback`);
    assert.equal(seen[0].account, 'chatgpt-main', label);
  }
  chatgptAccountState = { enabled: true, cooldown: { active: false } };

  // 2. Strict NO-SELF-REVIEW: Gemini builder + chatgpt-main quota hit refuses vertex-main (0 calls to vertex-main).
  seen.length = 0;
  behavior = 'rate_limit';
  cloneErr = null;
  const selfReviewBlocked = await runCliAsync([
    'review', '--repo', dir, '--base', 'main', '--head', 'feat/change',
    '--builder-model', 'gemini-3.8-flash', '--ap-socket', sockPath,
  ]);
  assert.notEqual(selfReviewBlocked.status, 0);
  assert.match(selfReviewBlocked.stderr, /refused fail-closed.*same-family review forbidden/);
  assert.equal(seen.length, 1);
  assert.equal(seen[0].account, 'chatgpt-main');

  // 3. Explicit --fallback-account "" and env ALAN_BLIND_REVIEW_FALLBACK_ACCOUNT="" disable fallback.
  seen.length = 0;
  const disabledCli = await runCliAsync([
    'review', '--repo', dir, '--base', 'main', '--head', 'feat/change',
    '--builder-model', 'deepseek/deepseek-v4.1-flash', '--fallback-account', '', '--ap-socket', sockPath,
  ]);
  assert.notEqual(disabledCli.status, 0);
  assert.equal(seen.length, 1);
  assert.equal(seen[0].account, 'chatgpt-main');

  seen.length = 0;
  const disabledEnv = await runCliAsync(
    [
      'review', '--repo', dir, '--base', 'main', '--head', 'feat/change',
      '--builder-model', 'deepseek/deepseek-v4.1-flash', '--ap-socket', sockPath,
    ],
    { env: { ...CLEAN_ENV, ALAN_BLIND_REVIEW_FALLBACK_ACCOUNT: '' } },
  );
  assert.notEqual(disabledEnv.status, 0);
  assert.equal(seen.length, 1);

  // 4. Explicit non-flagship --fallback-model fails closed upfront before ANY aP call.
  seen.length = 0;
  for (const nonFlagship of ['gemini-3.8-flash', 'gpt-6.2-sol', 'deepseek/deepseek-v4-pro']) {
    const res = await runCliAsync([
      'review', '--repo', dir, '--base', 'main', '--head', 'feat/change',
      '--builder-model', 'deepseek/deepseek-v4.1-flash',
      '--fallback-account', 'vertex-main', '--fallback-model', nonFlagship,
      '--ap-socket', sockPath,
    ]);
    assert.notEqual(res.status, 0, `${nonFlagship} must be rejected upfront`);
    assert.match(res.stderr, /not in the flagship reviewer allowlist/);
  }
  assert.equal(seen.length, 0, 'non-flagship fallback must fail before any aP call');

  // 5. Replacement allowlist excluding default fallback (gemini-4-neon) marks automatic fallback ineligible
  // instead of aborting valid primary reviews, and still fails closed without calling vertex-main on quota hit.
  const replacedAllowlist = [
    { id: 'gpt-5.4', family: 'openai' },
    { id: 'claude-opus-4-6', family: 'anthropic' },
  ];
  const dryReplaced = await runBlindReview({
    repo: dir, base: 'main', head: 'feat/change',
    builderModel: 'deepseek/deepseek-v4.1-flash',
    allowlist: replacedAllowlist,
    dryRun: true,
    env: CLEAN_ENV,
  });
  assert.equal(dryReplaced.ok, true);
  assert.equal(dryReplaced.llmfs.account, 'chatgpt-main');
  assert.equal(dryReplaced.llmfs.model, 'gpt-5.4');
  assert.equal(dryReplaced.llmfs.fallback.eligible, false);
  assert.match(dryReplaced.llmfs.fallback.reason, /not in the flagship reviewer allowlist/);

  seen.length = 0;
  behavior = 'rate_limit';
  cloneErr = null;
  await assert.rejects(
    () =>
      runBlindReview({
        repo: dir, base: 'main', head: 'feat/change',
        builderModel: 'deepseek/deepseek-v4.1-flash',
        allowlist: replacedAllowlist,
        apSocket: sockPath,
        env: CLEAN_ENV,
      }),
    /refused fail-closed.*not in the flagship reviewer allowlist/,
  );
  assert.equal(seen.length, 1);
  assert.equal(seen[0].account, 'chatgpt-main');
});

// --- Receipt verification & forgery resistance ---

test('verifyBlindReviewReceipt and CLI verify-receipt require llmfs-tool-free and reject forged or retired Engine B receipts', (t) => {
  const dir = createTempDir(t, 'alan-receipt-');
  const headSha = 'a'.repeat(40);
  const otherSha = 'b'.repeat(40);

  const validReceipt = {
    schema_version: 1,
    head_sha: headSha,
    base_sha: 'c'.repeat(40),
    builder_model: 'gemini-3.1-pro',
    builder_family: 'gemini',
    reviewer_model: 'gpt-6.3-astra',
    reviewer_family: 'openai',
    reviewer_flagship: true,
    isolation: { mode: 'ro', backend: 'llmfs-tool-free' },
    rounds: 1,
    max_rounds: 2,
    decision: 'approve',
    findings: [],
    created_at: new Date().toISOString(),
  };

  assert.equal(verifyBlindReviewReceipt(validReceipt, headSha).ok, true);
  assert.equal(verifyBlindReviewReceipt(validReceipt, otherSha).ok, false);

  // Forged non-flagship, same-family, spoofed family.
  const forgedNonFlagship = { ...validReceipt, reviewer_model: 'gpt-6.2-sol', reviewer_flagship: true };
  assert.equal(verifyBlindReviewReceipt(forgedNonFlagship, headSha).ok, false);
  assert.equal(
    verifyBlindReviewReceipt({ ...validReceipt, builder_model: 'gpt-5.3-codex', builder_family: 'openai' }, headSha).ok,
    false,
  );
  assert.equal(
    verifyBlindReviewReceipt(
      { ...validReceipt, builder_model: 'gpt-5.3-codex', builder_family: 'openai', reviewer_family: 'gemini' },
      headSha,
    ).ok,
    false,
  );

  // Invalid rounds / schema / unresolved blockers.
  assert.equal(verifyBlindReviewReceipt({ ...validReceipt, rounds: 3 }, headSha).ok, false);
  assert.equal(verifyBlindReviewReceipt({ ...validReceipt, rounds: 0 }, headSha).ok, false);
  assert.equal(verifyBlindReviewReceipt({ ...validReceipt, schema_version: 2 }, headSha).ok, false);
  assert.equal(
    verifyBlindReviewReceipt(
      { ...validReceipt, findings: [{ id: 'F1', severity: 'blocker', description: 'unfixed panic' }] },
      headSha,
    ).ok,
    false,
  );

  // Missing isolation, non-ro mode, and retired Engine B backends MUST fail closed.
  const withoutIsolation = { ...validReceipt };
  delete withoutIsolation.isolation;
  assert.equal(verifyBlindReviewReceipt(withoutIsolation, headSha).ok, false);
  assert.equal(
    verifyBlindReviewReceipt({ ...validReceipt, isolation: { mode: 'rw', backend: 'llmfs-tool-free' } }, headSha).ok,
    false,
  );
  for (const retired of ['seatbelt', 'bwrap', 'node-permission', 'none']) {
    assert.equal(
      verifyBlindReviewReceipt({ ...validReceipt, isolation: { mode: 'ro', backend: retired } }, headSha).ok,
      false,
      `retired backend "${retired}" must be rejected`,
    );
  }

  // CLI verify-receipt rejects forged file on disk.
  const forgedPath = path.join(dir, 'forged.json');
  fs.writeFileSync(forgedPath, JSON.stringify(forgedNonFlagship));
  const cliRes = runCli(['verify-receipt', '--receipt', forgedPath, '--head-sha', headSha]);
  assert.equal(cliRes.status, 1);
  assert.equal(JSON.parse(cliRes.stdout).ok, false);
});
