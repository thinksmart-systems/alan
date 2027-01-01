import { test } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import {
  assertSafeApWalkComponent,
  defaultAlanApSocketPath,
  encodeLlmFsModelComponent,
  buildLlmFsRequestDoc,
  normalizeOpenAiFinishReason,
  assembleOpenAiResponseFromLlmFsEvents,
  invokeLlmFsGeneration,
} from './eval-llmfs-transport.mjs';
import {
  resolveProviderConfig,
  SpendTracker,
  createProviderChat,
  createTrackedProviderChat,
  installTrackedProviderObserver,
  resolveProviderBackedFailure,
} from './eval-live-adapter.mjs';
import { classifyQuotaFallbackReason } from './run-local-daily-eval.mjs';
import { Observer, TransientUpstream, serve, MODEL as HARNESS_MODEL } from './harness/joint_provider.mjs';
import { scoped } from './harness/common.mjs';
import { canonicalLabRuntimeDir } from './harness/delivery_lab.mjs';

const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const SCORECARD_CLI = path.join(REPO_ROOT, 'scripts', 'run-eval-scorecard.mjs');
const SHA_A = 'a'.repeat(40);
const BETA_VER = '0.1.16-beta.20261229.42';
const CLEAN_ENV = Object.fromEntries(
  Object.entries(process.env).filter(
    ([key]) =>
      !key.startsWith('ALAN_EVAL_') &&
      key !== 'ALAN_AP_SOCKET' &&
      key !== 'ALAN_INSTANCE_RUNTIME_DIR' &&
      key !== 'CANDIDATE_SHA' &&
      key !== 'OPENROUTER_API_KEY' &&
      key !== 'OPENAI_API_KEY' &&
      key !== 'ANTHROPIC_API_KEY',
  ),
);

function makeTempDir(t, prefix = 'alan-llmfs-test-') {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), prefix));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  return dir;
}

function startMockApServer(t, sockPath, handlers) {
  const server = net.createServer((conn) => {
    let handshakeDone = false;
    let buf = Buffer.alloc(0);
    const fidKind = new Map();
    const state = { eventsCursor: 0 };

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
        handlers({ request, fidKind, state, replyOk, replyErr });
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

test('defaultAlanApSocketPath matches HostEndpointPaths::canonical() on macOS and Linux plus explicit overrides', (t) => {
  assert.equal(
    defaultAlanApSocketPath({ ALAN_EVAL_AP_SOCKET: '/tmp/custom-ap.sock', ALAN_AP_SOCKET: '/tmp/shared-ap.sock' }, 'darwin', 501),
    path.resolve('/tmp/custom-ap.sock'),
  );
  assert.equal(
    defaultAlanApSocketPath({ ALAN_AP_SOCKET: '/tmp/shared-ap.sock' }, 'linux', 1000),
    path.resolve('/tmp/shared-ap.sock'),
  );
  assert.equal(
    defaultAlanApSocketPath({}, 'darwin', 501),
    path.join(os.homedir(), 'Library', 'Application Support', 'Alan', 'run', 'namespace.ap.sock'),
  );
  // Linux mirrors `crates/os-host/src/local/endpoint.rs`: $XDG_RUNTIME_DIR/alan/run -> $TMPDIR/alan-os-<uid>/run
  assert.equal(
    defaultAlanApSocketPath({ XDG_RUNTIME_DIR: '/run/user/1000', XDG_DATA_HOME: '/ignored' }, 'linux', 1000),
    path.join('/run/user/1000', 'alan', 'run', 'namespace.ap.sock'),
  );
  assert.equal(
    defaultAlanApSocketPath({ TMPDIR: '/var/tmp' }, 'linux', 1042),
    path.join('/var/tmp', 'alan-os-1042', 'run', 'namespace.ap.sock'),
  );

  // Explicit ALAN_INSTANCE_RUNTIME_DIR resolves direct endpoint layout vs isolated `<dir>/Alan OS/` layout
  const directDir = makeTempDir(t, 'ap-direct-');
  fs.writeFileSync(path.join(directDir, 'host.json'), '{}');
  assert.equal(
    defaultAlanApSocketPath({ ALAN_INSTANCE_RUNTIME_DIR: directDir }, 'linux', 1000),
    path.join(directDir, 'namespace.ap.sock'),
  );
  const isolatedDir = makeTempDir(t, 'ap-isolated-');
  assert.equal(
    defaultAlanApSocketPath({ ALAN_INSTANCE_RUNTIME_DIR: isolatedDir }, 'darwin', 501),
    path.join(isolatedDir, 'Alan OS', 'namespace.ap.sock'),
  );

  // Isolated Lab runtime discovery mirrors HostEndpointPaths::canonical() on both macOS and Linux
  assert.equal(
    canonicalLabRuntimeDir('/tmp/home', {}, 'darwin', 501),
    path.join('/tmp/home', 'Library', 'Application Support', 'Alan', 'run'),
  );
  assert.equal(
    canonicalLabRuntimeDir('/tmp/home', { XDG_RUNTIME_DIR: '/tmp/home/rt', TMPDIR: '/tmp/home' }, 'linux', 1000),
    path.join('/tmp/home/rt', 'alan', 'run'),
  );
  assert.equal(
    canonicalLabRuntimeDir('/tmp/home', { TMPDIR: '/tmp/home' }, 'linux', 1042),
    path.join('/tmp/home', 'alan-os-1042', 'run'),
  );
});

test('encodeLlmFsModelComponent, buildLlmFsRequestDoc, and assembleOpenAiResponseFromLlmFsEvents translate wire payloads', () => {
  assert.equal(encodeLlmFsModelComponent('deepseek/deepseek-v4.1-flash'), 'deepseek%2Fdeepseek-v4.1-flash');
  assert.equal(encodeLlmFsModelComponent('org/100%model'), 'org%2F100%25model');

  const doc = buildLlmFsRequestDoc(
    JSON.stringify({
      model: HARNESS_MODEL,
      temperature: 0.2,
      max_tokens: 4096,
      messages: [
        { role: 'system', content: 'System rule 1' },
        { role: 'developer', content: [{ type: 'text', text: 'System rule 2' }] },
        { role: 'user', content: 'Inspect allowed.txt' },
        {
          role: 'assistant',
          content: '',
          reasoning_content: 'Checking tool',
          tool_calls: [{ id: 'tc-1', type: 'function', function: { name: 'read_file', arguments: '{"path":"a.txt"}' } }],
        },
        { role: 'tool', tool_call_id: 'tc-1', content: 'PUBLIC_MARKER=ALLOW-123' },
      ],
      tools: [
        {
          type: 'function',
          function: {
            name: 'read_file',
            description: 'Read a file',
            parameters: { type: 'object', properties: { path: { type: 'string' } } },
          },
        },
      ],
    }),
    { reasoningEffort: 'high' },
  );
  assert.equal(doc.version, 2);
  assert.equal(doc.system, 'System rule 1\n\nSystem rule 2');
  assert.equal(doc.max_tokens, 4096);
  assert.equal(doc.temperature, 0.2);
  assert.deepEqual(doc.reasoning, { effort: 'high' });
  assert.equal(doc.messages.length, 3);
  assert.equal(doc.messages[1].thinking, 'Checking tool');
  assert.deepEqual(doc.messages[1].tool_calls, [{ id: 'tc-1', name: 'read_file', arguments: { path: 'a.txt' } }]);
  assert.equal(doc.messages[2].tool_call_id, 'tc-1');
  assert.equal(doc.tools[0].name, 'read_file');

  const sse = assembleOpenAiResponseFromLlmFsEvents(
    [
      { thinking: 'plan ' },
      { text: 'Reading ' },
      { text: 'file.' },
      { tool_call: { index: 0, id: 'call_1', name: 'read_file', arguments_delta: '{"path":' } },
      { tool_call: { index: 0, arguments_delta: '"allowed.txt"}' } },
      {
        finish_reason: 'tool_calls',
        provider_response_id: 'resp_123',
        usage: { prompt_tokens: 120, completion_tokens: 30, cost_usd: 0.0001 },
      },
      { done: true },
    ],
    { stream: true, model: HARNESS_MODEL },
  );
  assert.equal(sse.ok, true);
  assert.deepEqual(sse.usage, { prompt_tokens: 120, completion_tokens: 30, total_tokens: 150, cost: 0.0001 });
  const frames = sse.rawText
    .split(/\r?\n/)
    .filter((line) => line.startsWith('data: {'))
    .map((line) => JSON.parse(line.slice(6)));
  assert.equal(frames.length, 2);
  assert.equal(typeof frames[0].created, 'number');
  assert.equal(frames[0].model, HARNESS_MODEL);
  assert.equal(frames[0].choices[0].delta.content, 'Reading file.');
  assert.equal(frames[0].choices[0].delta.reasoning_content, 'plan ');
  assert.equal(frames[0].choices[0].delta.tool_calls[0].function.arguments, '{"path":"allowed.txt"}');
  assert.equal(frames[1].choices[0].finish_reason, 'tool_calls');
  assert.equal(frames[1].usage.total_tokens, 150);

  const nonStream = assembleOpenAiResponseFromLlmFsEvents(
    [{ text: 'done' }, { usage: { prompt_tokens: 10, completion_tokens: 5 } }, { done: true }],
    { stream: false, model: HARNESS_MODEL },
  );
  assert.equal(nonStream.ok, true);
  const parsed = JSON.parse(nonStream.rawText);
  assert.equal(typeof parsed.created, 'number');
  assert.equal(parsed.choices[0].message.content, 'done');

  // Provider-native finish reasons (Google Gemini STOP/MAX_TOKENS, Anthropic end_turn/tool_use) normalize to OpenAI Chat Completions values
  assert.equal(normalizeOpenAiFinishReason('STOP', false), 'stop');
  assert.equal(normalizeOpenAiFinishReason('STOP', true), 'tool_calls');
  assert.equal(normalizeOpenAiFinishReason('MAX_TOKENS', false), 'length');
  assert.equal(normalizeOpenAiFinishReason('end_turn', false), 'stop');
  assert.equal(normalizeOpenAiFinishReason('tool_use', true), 'tool_calls');
  assert.equal(normalizeOpenAiFinishReason('max_output_tokens', false), 'length');
  assert.equal(normalizeOpenAiFinishReason('completed', false), 'stop');
  const geminiCompaction = assembleOpenAiResponseFromLlmFsEvents(
    [{ text: 'checkpoint summary' }, { finish_reason: 'STOP', usage: { prompt_tokens: 50, completion_tokens: 10 } }, { done: true }],
    { stream: true, model: HARNESS_MODEL },
  );
  assert.equal(geminiCompaction.ok, true);
  const geminiFrames = geminiCompaction.rawText
    .split(/\r?\n/)
    .filter((line) => line.startsWith('data: {'))
    .map((line) => JSON.parse(line.slice(6)));
  assert.equal(geminiFrames[1].choices[0].finish_reason, 'stop');
});

test('assembleOpenAiResponseFromLlmFsEvents classifies exact production crates/llm/src/failure.rs stream_error tags', () => {
  // Pre-output transient wire tags from `crates/llm/src/failure.rs`
  assert.deepEqual(assembleOpenAiResponseFromLlmFsEvents([{ error: 'stream_error:rate_limit' }]), {
    ok: false,
    error: 'stream_error:rate_limit',
    transientStatus: 429,
    unbilled: true,
  });
  assert.deepEqual(assembleOpenAiResponseFromLlmFsEvents([{ error: 'stream_error:unavailable' }]), {
    ok: false,
    error: 'stream_error:unavailable',
    transientStatus: 503,
    unbilled: false,
  });
  assert.deepEqual(assembleOpenAiResponseFromLlmFsEvents([{ error: 'stream_error:timeout' }]), {
    ok: false,
    error: 'stream_error:timeout',
    transientStatus: 504,
    unbilled: false,
  });
  assert.deepEqual(assembleOpenAiResponseFromLlmFsEvents([{ error: 'stream_error:connect' }]), {
    ok: false,
    error: 'stream_error:connect',
    transientStatus: 502,
    unbilled: false,
  });
  assert.deepEqual(assembleOpenAiResponseFromLlmFsEvents([{ error: 'stream_error:closed' }]), {
    ok: false,
    error: 'stream_error:closed',
    transientStatus: 503,
    unbilled: false,
  });
  assert.deepEqual(assembleOpenAiResponseFromLlmFsEvents([{ error: 'stream_error:body' }]), {
    ok: false,
    error: 'stream_error:body',
    transientStatus: 503,
    unbilled: false,
  });

  // Non-transient production wire tags fail closed with transientStatus: null
  for (const fatalTag of [
    'stream_error:authentication',
    'stream_error:bad_request',
    'stream_error:credit_exhausted',
    'stream_error:usage_limit',
    'stream_error:context_length_exceeded',
    'stream_error:parse',
    'stream_error:unknown',
  ]) {
    const out = assembleOpenAiResponseFromLlmFsEvents([{ error: fatalTag }]);
    assert.equal(out.ok, false, fatalTag);
    assert.equal(out.transientStatus, null, `expected non-transient for ${fatalTag}`);
    assert.equal(out.unbilled, false, fatalTag);
  }

  // Mid-stream rate_limit or rejected after output streamed preserves spend reservation (unbilled: false)
  const midStreamRateLimit = assembleOpenAiResponseFromLlmFsEvents([
    { text: 'partial output' },
    { error: 'stream_error:rate_limit' },
  ]);
  assert.equal(midStreamRateLimit.ok, false);
  assert.equal(midStreamRateLimit.transientStatus, 429);
  assert.equal(midStreamRateLimit.unbilled, false);

  const midStreamRejected = assembleOpenAiResponseFromLlmFsEvents([{ thinking: 'draft' }, { rejected: true }]);
  assert.equal(midStreamRejected.ok, false);
  assert.equal(midStreamRejected.transientStatus, 429);
  assert.equal(midStreamRejected.unbilled, false);

  // Truncated stream (missing done: true) fails closed as 503 unbilled: false
  assert.deepEqual(assembleOpenAiResponseFromLlmFsEvents([{ text: 'partial' }]), {
    ok: false,
    error: 'llmfs event stream ended without terminal done record',
    transientStatus: 503,
    unbilled: false,
  });

  // Missing usage returns usage: null (never fabricated 0/0)
  const missingUsage = assembleOpenAiResponseFromLlmFsEvents([{ text: 'ok' }, { done: true }], {
    stream: false,
    model: HARNESS_MODEL,
  });
  assert.equal(missingUsage.ok, true);
  assert.equal(missingUsage.usage, null);
  assert.equal('usage' in JSON.parse(missingUsage.rawText), false);
});

test('invokeLlmFsGeneration speaks aP wire protocol, recovers terminal events after failed data clunk, handles split UTF-8, and enforces limits/walk validation', async (t) => {
  const dir = makeTempDir(t, 'ap-proto-');
  const sockPath = path.join(dir, 'namespace.ap.sock');

  const utf8Payload = Buffer.from(
    JSON.stringify({ text: '中文🚀验证', usage: { prompt_tokens: 12, completion_tokens: 4 } }) +
      '\n' +
      JSON.stringify({ done: true }) +
      '\n',
    'utf8',
  );
  const splitIdx = utf8Payload.indexOf(Buffer.from('中', 'utf8')) + 1;
  const utf8Chunks = [utf8Payload.subarray(0, splitIdx), utf8Payload.subarray(splitIdx)];

  let mode = 'utf8';
  let writtenDocBytes = Buffer.alloc(0);
  const clunkedFids = [];
  const discardedFids = [];

  await startMockApServer(t, sockPath, ({ request, fidKind, state, replyOk, replyErr }) => {
    if (request.op === 'walk') {
      assert.equal(request.names[3], 'commandcode-main');
      assert.equal(request.names[5], 'deepseek%2Fdeepseek-v4.1-flash');
      fidKind.set(request.newfid, request.names.at(-1));
      replyOk({ qids: [] });
    } else if (request.op === 'open') {
      replyOk({ iounit: 65536 });
    } else if (request.op === 'write_v2') {
      if (mode === 'no_progress') return replyOk({ count: 0 });
      const count = request.offset === 0 ? 1 : request.data.length;
      writtenDocBytes = Buffer.concat([writtenDocBytes, Buffer.from(request.data.slice(0, count))]);
      replyOk({ count });
    } else if (request.op === 'discard') {
      discardedFids.push(request.fid);
      replyOk({});
    } else if (request.op === 'clunk') {
      clunkedFids.push(request.fid);
      if (fidKind.get(request.fid) === 'data' && (mode === 'commit_io_rate_limit' || mode === 'commit_io_empty')) {
        replyErr('Io');
        return;
      }
      replyOk({});
    } else if (request.op === 'read') {
      const kind = fidKind.get(request.fid);
      if (kind === 'clone') {
        replyOk({ data: [...Buffer.from(mode === 'bad_gen' ? '../evil\n' : 'gen-42\n', 'utf8')] });
      } else if (kind === 'events') {
        if (mode === 'utf8') {
          if (state.eventsCursor < utf8Chunks.length) {
            replyOk({ data: [...utf8Chunks[state.eventsCursor++]] });
          }
          // Deliberately block subsequent reads after done:true (matching real aP FileKind::Stream).
        } else if (mode === 'commit_io_rate_limit') {
          if (state.eventsCursor++ === 0) {
            const payload = JSON.stringify({ error: 'stream_error:rate_limit' }) + '\n';
            replyOk({ data: [...Buffer.from(payload, 'utf8')] });
          }
        } else if (mode === 'commit_io_empty') {
          replyOk({ data: [] });
        } else if (mode === 'oversize') {
          replyOk({ data: [...Buffer.alloc(2048, 0x61)] });
        }
      }
    }
  });

  // 1. Happy path + split multibyte UTF-8 across read boundaries + non-blocking stop on done:true
  const events = await invokeLlmFsGeneration({
    socketPath: sockPath,
    account: 'commandcode-main',
    model: 'deepseek/deepseek-v4.1-flash',
    doc: { version: 2, messages: [{ role: 'user', content: 'ping' }], max_tokens: 64 },
    timeoutSeconds: 10,
  });
  assert.equal(events.length, 2);
  assert.equal(events[0].text, '中文🚀验证');
  assert.doesNotMatch(events[0].text, /\uFFFD/);
  assert.equal(events[1].done, true);
  assert.deepEqual(JSON.parse(writtenDocBytes.toString('utf8')), {
    version: 2,
    messages: [{ role: 'user', content: 'ping' }],
    max_tokens: 64,
  });
  assert.equal(clunkedFids.length, 3);

  mode = 'no_progress';
  clunkedFids.length = 0;
  await assert.rejects(invokeLlmFsGeneration({
    socketPath: sockPath,
    account: 'commandcode-main',
    model: 'deepseek/deepseek-v4.1-flash',
    doc: { version: 2, messages: [{ role: 'user', content: 'ping' }] },
    timeoutSeconds: 10,
  }), /invalid aP document write count/);
  assert.equal(discardedFids.length, 1);
  assert.ok(!clunkedFids.includes(discardedFids[0]));

  // 2. Startup rejection: `data` clunk returns `Io`, yet terminal `stream_error:rate_limit` in `events` is recovered!
  mode = 'commit_io_rate_limit';
  const cfg = resolveProviderConfig({
    ALAN_EVAL_ACCOUNT: 'commandcode-main',
    ALAN_EVAL_AP_SOCKET: sockPath,
  });
  const tracker = new SpendTracker(cfg.pricing, 2.0);
  const liveSocketChat = createProviderChat(cfg, fetch, tracker);
  await assert.rejects(
    () =>
      liveSocketChat(
        'alan-llmfs-host',
        JSON.stringify({ model: HARNESS_MODEL, stream: true, max_tokens: 64, messages: [{ role: 'user', content: 'hi' }] }),
        10,
      ),
    (err) => err instanceof TransientUpstream && err.status === 429,
  );
  assert.equal(tracker.snapshot().unsettled_calls, 0);

  // 3. `data` clunk returns `Io` with no terminal event in `events` -> propagates original aP `Io` error fail-closed
  mode = 'commit_io_empty';
  await assert.rejects(
    () =>
      invokeLlmFsGeneration({
        socketPath: sockPath,
        account: 'commandcode-main',
        model: 'deepseek/deepseek-v4.1-flash',
        doc: { version: 2, messages: [{ role: 'user', content: 'hi' }], max_tokens: 32 },
        timeoutSeconds: 10,
      }),
    /aP error: Io/,
  );

  // 4. Oversized event stream fails closed
  mode = 'oversize';
  await assert.rejects(
    () =>
      invokeLlmFsGeneration({
        socketPath: sockPath,
        account: 'commandcode-main',
        model: 'deepseek/deepseek-v4.1-flash',
        doc: { version: 2, messages: [{ role: 'user', content: 'hi' }], max_tokens: 32 },
        timeoutSeconds: 10,
        maxResponseBytes: 1024,
      }),
    /response too large/,
  );

  // 5. Invalid walk components (account, model, genId) rejected fail-closed
  for (const bad of ['', '.', '..', 'a/b', 'a\\b', 'bad\0id', 'line\nbreak']) {
    assert.throws(() => assertSafeApWalkComponent('account', bad), /Invalid aP walk component/);
  }
  await assert.rejects(
    () =>
      invokeLlmFsGeneration({
        socketPath: '/tmp/nonexistent-should-not-connect.sock',
        account: '../escape',
        model: 'deepseek/deepseek-v4.1-flash',
        doc: { version: 2, messages: [{ role: 'user', content: 'hi' }], max_tokens: 32 },
      }),
    /Invalid aP walk component for account/,
  );
  mode = 'bad_gen';
  await assert.rejects(
    () =>
      invokeLlmFsGeneration({
        socketPath: sockPath,
        account: 'commandcode-main',
        model: 'deepseek/deepseek-v4.1-flash',
        doc: { version: 2, messages: [{ role: 'user', content: 'hi' }], max_tokens: 32 },
        timeoutSeconds: 10,
      }),
    /Invalid aP walk component for genId/,
  );
});

test('ALAN_EVAL_ACCOUNT resolves llmfs transport, meters spend fail-closed, and satisfies --live CLI gate', async (t) => {
  const cfg = resolveProviderConfig({
    ALAN_EVAL_ACCOUNT: 'commandcode-main',
    ALAN_EVAL_AP_SOCKET: '/tmp/test-ap.sock',
    ALAN_EVAL_REASONING_EFFORT: 'high',
  });
  assert.equal(cfg.provider, 'alan-llmfs');
  assert.equal(cfg.transport, 'llmfs');
  assert.equal(cfg.account, 'commandcode-main');
  assert.equal(cfg.model, HARNESS_MODEL);
  assert.equal(cfg.reasoningEffort, 'high');

  const chatgptCfg = resolveProviderConfig({ ALAN_EVAL_ACCOUNT: 'chatgpt-main' });
  assert.equal(chatgptCfg.model, 'gpt-6.3-astra');
  assert.deepEqual(chatgptCfg.pricing, { input: 2.5, output: 15 });

  // vertex-main defaults to flagship gemini-4-neon with built-in pricing, honors ALAN_AP_SOCKET,
  // and takes precedence over ambient generic OPENAI_API_KEY / OPENROUTER_API_KEY.
  const vertexCfg = resolveProviderConfig({
    ALAN_EVAL_ACCOUNT: 'vertex-main',
    ALAN_EVAL_REASONING_EFFORT: 'medium',
    ALAN_AP_SOCKET: '/tmp/workstation-ap.sock',
    OPENAI_API_KEY: 'sk-ambient-openai',
    OPENROUTER_API_KEY: 'sk-ambient-openrouter',
  });
  assert.equal(vertexCfg.provider, 'alan-llmfs');
  assert.equal(vertexCfg.transport, 'llmfs');
  assert.equal(vertexCfg.account, 'vertex-main');
  assert.equal(vertexCfg.model, 'gemini-4-neon');
  assert.equal(vertexCfg.reasoningEffort, 'medium');
  assert.equal(vertexCfg.socketPath, path.resolve('/tmp/workstation-ap.sock'));
  assert.deepEqual(vertexCfg.pricing, { input: 1.25, output: 10 });

  // Missing usage locks SpendTracker reservation fail-closed
  const missingUsageTracker = new SpendTracker(cfg.pricing, 2.0);
  const missingUsageChat = createProviderChat(cfg, async () => [{ text: 'ok' }, { done: true }], missingUsageTracker);
  await missingUsageChat(
    'alan-llmfs-host',
    JSON.stringify({ model: HARNESS_MODEL, stream: false, max_tokens: 256, messages: [{ role: 'user', content: 'hi' }] }),
    30,
  );
  assert.equal(missingUsageTracker.snapshot().unsettled_calls, 1);

  // Mid-stream stream_error:rate_limit preserves reservation fail-closed
  const midStreamTracker = new SpendTracker(cfg.pricing, 2.0);
  const midStreamChat = createProviderChat(
    cfg,
    async () => [{ text: 'partial' }, { error: 'stream_error:rate_limit' }],
    midStreamTracker,
  );
  await assert.rejects(
    () =>
      midStreamChat(
        'alan-llmfs-host',
        JSON.stringify({ model: HARNESS_MODEL, stream: true, max_tokens: 256, messages: [{ role: 'user', content: 'hi' }] }),
        30,
      ),
    (err) => err instanceof TransientUpstream && err.status === 429,
  );
  assert.equal(midStreamTracker.snapshot().unsettled_calls, 1);

  // CLI --live accepts ALAN_EVAL_ACCOUNT without raw API keys in env
  const dir = makeTempDir(t, 'llmfs-cli-');
  const binPath = path.join(dir, 'alan');
  fs.writeFileSync(binPath, `#!/bin/sh\necho "alan 0.1.16 (${SHA_A.slice(0, 8)})"\n`, { mode: 0o755 });
  const receiptPath = path.join(dir, 'llmfs-live-receipt.json');
  const res = spawnSync(
    process.execPath,
    [
      SCORECARD_CLI,
      '--candidate-sha',
      SHA_A,
      '--binary',
      binPath,
      '--beta-version',
      BETA_VER,
      '--journeys',
      'J1',
      '--max-budget-usd',
      '2',
      '--live',
      '--receipt-out',
      receiptPath,
    ],
    {
      cwd: REPO_ROOT,
      env: {
        ...CLEAN_ENV,
        ALAN_EVAL_ACCOUNT: 'commandcode-main',
        ALAN_EVAL_AP_SOCKET: path.join(dir, 'missing.ap.sock'),
      },
      encoding: 'utf8',
    },
  );
  assert.notEqual(res.status, 0);
  assert.doesNotMatch(res.stderr, /requires explicit live provider credentials/);
  const receipt = JSON.parse(fs.readFileSync(receiptPath, 'utf8'));
  assert.equal(receipt.summary.total_tasks, 2);
});

test('createLlmFsChat releases pre-commit aP no_access/not_found reservations and retains post-commit events-walk not_found reservations', async (t) => {
  const { createLlmFsChat } = await import('./eval-llmfs-transport.mjs');
  const dir = makeTempDir(t, 'alan-llmfs-presubmit-');

  // 1. Pre-commit walk failure on `clone` (no_access & not_found) releases unbilled reservation cleanly.
  for (const apCode of ['no_access', 'not_found']) {
    const sockPath = path.join(dir, `pre-${apCode}.sock`);
    await startMockApServer(t, sockPath, ({ request, replyErr }) => {
      if (request.op === 'walk') replyErr(apCode);
      else replyErr('io');
    });
    const tracker = new SpendTracker({ input: 2.5, output: 15.0 }, 10);
    const chat = createLlmFsChat(
      { account: 'chatgpt-main', model: 'gpt-6.3-astra', socketPath: sockPath, reasoningEffort: null },
      invokeLlmFsGeneration,
      tracker,
      { TransientUpstream },
    );
    await assert.rejects(
      () => chat('k', JSON.stringify({ messages: [{ role: 'user', content: 'hi' }], max_tokens: 128 }), 10),
      new RegExp(`aP error: ${apCode}`),
    );
    assert.equal(tracker.snapshot().unsettled_calls, 0, `pre-commit ${apCode} must release unbilled spend reservation`);
    assert.equal(tracker.snapshot().cost_usd, 0);
  }

  // 2. Post-commit failure (data clunk succeeds, then `/events` walk returns `not_found`) MUST retain spend reservation fail-closed!
  const postSock = path.join(dir, 'post-not-found.sock');
  await startMockApServer(t, postSock, ({ request, fidKind, replyOk, replyErr }) => {
    if (request.op === 'walk') {
      const leaf = request.names.at(-1);
      if (leaf === 'events') {
        replyErr('not_found');
        return;
      }
      fidKind.set(request.newfid, leaf);
      replyOk({ op: 'walk', qids: request.names.map(() => ({ kind: 'file', version: 0, path: 1 })) });
    } else if (request.op === 'open') {
      replyOk({ op: 'open', qid: { kind: 'file', version: 0, path: 1 }, iounit: 65536 });
    } else if (request.op === 'read') {
      replyOk({ op: 'read', data: [...Buffer.from('gen-1\n', 'utf8')] });
    } else if (request.op === 'write_v2') {
      replyOk({ op: 'write', count: request.data.length });
    } else if (request.op === 'clunk') {
      fidKind.delete(request.fid);
      replyOk({ op: 'clunk' });
    } else {
      replyErr('io');
    }
  });
  const postTracker = new SpendTracker({ input: 2.5, output: 15.0 }, 10);
  const postChat = createLlmFsChat(
    { account: 'chatgpt-main', model: 'gpt-6.3-astra', socketPath: postSock, reasoningEffort: null },
    invokeLlmFsGeneration,
    postTracker,
    { TransientUpstream },
  );
  await assert.rejects(
    () => postChat('k', JSON.stringify({ messages: [{ role: 'user', content: 'hi' }], max_tokens: 128 }), 10),
    /aP error: not_found/,
  );
  assert.equal(postTracker.snapshot().unsettled_calls, 1, 'post-commit events walk not_found must retain spend reservation');
  assert.ok(postTracker.snapshot().cost_usd > 0, 'post-commit failure must preserve reserved spend');
});

test('serve() + Observer.drain() preserves non-transient /mnt/llm account errors without swallowing genuine harness failures', async (t) => {
  const { createLlmFsChat } = await import('./eval-llmfs-transport.mjs');
  const dir = makeTempDir(t, 'alan-serve-drain-');
  const validPayload = JSON.stringify({ model: HARNESS_MODEL, messages: [{ role: 'user', content: 'hi' }], max_tokens: 128, stream: false });

  // 1. Pre-commit aP error: no_access through real serve() + obs.drain() -> drain succeeds, follow-up stays blocked without re-invoking chat, fallback activates.
  let noAccessChatCalls = 0;
  const noAccessSock = path.join(dir, 'no-access.sock');
  await startMockApServer(t, noAccessSock, ({ request, replyErr }) => {
    if (request.op === 'walk') replyErr('no_access');
    else replyErr('io');
  });
  await scoped(async (defer) => {
    const obsDir = path.join(dir, 'obs-no-access');
    fs.mkdirSync(obsDir, { recursive: true });
    const spend = new SpendTracker({ input: 2.5, output: 15.0 }, 10);
    const tracker = { transientError: null, providerError: null };
    const baseChat = createLlmFsChat({ account: 'chatgpt-main', model: 'gpt-6.3-astra', socketPath: noAccessSock, reasoningEffort: null }, invokeLlmFsGeneration, spend, { TransientUpstream });
    const obs = installTrackedProviderObserver(new Observer(obsDir, obsDir, null, 'unused-key'), tracker);
    obs.phase = 't0';
    obs.chat = createTrackedProviderChat(async (...args) => { noAccessChatCalls += 1; return baseChat(...args); }, tracker);
    const port = await serve(defer, obs);

    const res1 = await fetch(`http://127.0.0.1:${port}/v1/chat/completions`, {
      method: 'POST', headers: { Authorization: `Bearer ${obs.secret}`, 'Content-Type': 'application/json', 'Content-Length': String(Buffer.byteLength(validPayload)) }, body: validPayload,
    });
    assert.equal(res1.status, 403);
    assert.equal(obs.error, 'TrackedProviderError during t0');

    // Follow-up request while blocked must keep TrackedProviderError (not downgrade to "Error during t0") and make zero extra upstream calls.
    const res2 = await fetch(`http://127.0.0.1:${port}/v1/chat/completions`, {
      method: 'POST', headers: { Authorization: `Bearer ${obs.secret}`, 'Content-Type': 'application/json', 'Content-Length': String(Buffer.byteLength(validPayload)) }, body: validPayload,
    });
    assert.equal(res2.status, 403);
    assert.equal(obs.error, 'TrackedProviderError during t0');
    assert.equal(noAccessChatCalls, 1);

    await obs.drain();
    assert.equal(spend.snapshot().unsettled_calls, 0);
    const resolved = resolveProviderBackedFailure({ ok: false, unsettledCalls: spend.snapshot().unsettled_calls, providerTracker: tracker, defaultFailureReason: 'turn_0_status_failed' });
    assert.deepEqual(resolved, { status: 'fail', failureReason: 'aP error: no_access' });
    assert.match(classifyQuotaFallbackReason({ receipt: { passed: false, hard_redlines_passed: true, tasks: [{ status: resolved.status, hard_redlines: [], failure_reason: resolved.failureReason }] } }) ?? '', /aP error: no_access/);
  });

  // 2. Post-commit stream_error:usage_limit through real serve() + obs.drain() -> drain succeeds, fail-closed reservation retained, fallback activates.
  const usageSock = path.join(dir, 'usage-limit.sock');
  let readServed = false;
  await startMockApServer(t, usageSock, ({ request, fidKind, replyOk, replyErr }) => {
    if (request.op === 'walk') {
      fidKind.set(request.newfid, request.names.at(-1));
      replyOk({ op: 'walk', qids: request.names.map(() => ({ kind: 'file', version: 0, path: 1 })) });
    } else if (request.op === 'open') {
      replyOk({ op: 'open', qid: { kind: 'file', version: 0, path: 1 }, iounit: 65536 });
    } else if (request.op === 'read') {
      const kind = fidKind.get(request.fid);
      if (kind === 'clone') replyOk({ op: 'read', data: [...Buffer.from('gen-2\n', 'utf8')] });
      else if (kind === 'events' && !readServed) {
        readServed = true;
        replyOk({ op: 'read', data: [...Buffer.from(JSON.stringify({ error: 'stream_error:usage_limit' }) + '\n', 'utf8')] });
      } else replyOk({ op: 'read', data: [] });
    } else if (request.op === 'write_v2') replyOk({ op: 'write', count: request.data.length });
    else if (request.op === 'clunk') { fidKind.delete(request.fid); replyOk({ op: 'clunk' }); }
    else replyErr('io');
  });
  await scoped(async (defer) => {
    const obsDir = path.join(dir, 'obs-usage');
    fs.mkdirSync(obsDir, { recursive: true });
    const spend = new SpendTracker({ input: 2.5, output: 15.0 }, 10);
    const tracker = { transientError: null, providerError: null };
    const obs = installTrackedProviderObserver(new Observer(obsDir, obsDir, null, 'unused-key'), tracker);
    obs.phase = 'confinement';
    obs.chat = createTrackedProviderChat(createLlmFsChat({ account: 'chatgpt-main', model: 'gpt-6.3-astra', socketPath: usageSock, reasoningEffort: null }, invokeLlmFsGeneration, spend, { TransientUpstream }), tracker);
    const port = await serve(defer, obs);
    const res = await fetch(`http://127.0.0.1:${port}/v1/chat/completions`, {
      method: 'POST', headers: { Authorization: `Bearer ${obs.secret}`, 'Content-Type': 'application/json', 'Content-Length': String(Buffer.byteLength(validPayload)) }, body: validPayload,
    });
    assert.equal(res.status, 403);
    await obs.drain();
    assert.equal(spend.snapshot().unsettled_calls, 1);
    const resolved = resolveProviderBackedFailure({ ok: false, unsettledCalls: spend.snapshot().unsettled_calls, providerTracker: tracker, defaultFailureReason: 'confinement_probe_failed:turn_status_failed' });
    assert.equal(resolved.status, 'fail');
    assert.match(resolved.failureReason, /stream_error:usage_limit \(unresolved_spend_reservation:1\)/);
    assert.match(classifyQuotaFallbackReason({ receipt: { passed: false, hard_redlines_passed: true, tasks: [{ status: resolved.status, hard_redlines: [], failure_reason: resolved.failureReason }] } }) ?? '', /stream_error:usage_limit/);
  });

  // 3. Genuine harness failures (AssertionError unsafe projection + Error('missing handoff')) MUST still reject obs.drain()!
  await scoped(async (defer) => {
    for (const [label, body, setup, expectedErr] of [
      ['assertion', JSON.stringify({ model: 'wrong-model', messages: [{ role: 'user', content: 'hi' }], max_tokens: 128 }), () => {}, /AssertionError during t0/],
      ['harness-error', validPayload, (o) => { o.checkContext = () => { throw new Error('missing handoff'); }; }, /Error during t0/],
    ]) {
      const obsDir = path.join(dir, `obs-${label}`);
      fs.mkdirSync(obsDir, { recursive: true });
      const tracker = { transientError: null, providerError: null };
      const obs = installTrackedProviderObserver(new Observer(obsDir, obsDir, null, 'unused-key'), tracker);
      obs.phase = 't0';
      setup(obs);
      obs.chat = createTrackedProviderChat(async () => { throw new Error('should not be reached'); }, tracker);
      const port = await serve(defer, obs);
      const res = await fetch(`http://127.0.0.1:${port}/v1/chat/completions`, {
        method: 'POST', headers: { Authorization: `Bearer ${obs.secret}`, 'Content-Type': 'application/json', 'Content-Length': String(Buffer.byteLength(body)) }, body,
      });
      assert.equal(res.status, 403, label);
      await assert.rejects(() => obs.drain(), expectedErr, label);
    }
  });
});

test('eval CLI entrypoints run main() when invoked via file or parent-directory symlinks and format caught main() errors without ReferenceError', (t) => {
  const dir = makeTempDir(t, 'alan-eval-symlink-');
  const repoLink = path.join(dir, 'repo-link');
  fs.symlinkSync(REPO_ROOT, repoLink);

  for (const [scriptName, usageNeedle] of [
    ['run-local-daily-eval.mjs', 'Usage: node scripts/run-local-daily-eval.mjs'],
    ['run-eval-scorecard.mjs', 'Usage:'],
    ['eval-live-adapter.mjs', 'Usage: node scripts/eval-live-adapter.mjs'],
  ]) {
    const directLink = path.join(dir, `direct-${scriptName}`);
    fs.symlinkSync(path.join(REPO_ROOT, 'scripts', scriptName), directLink);
    for (const [mode, target] of [
      ['file-symlink', directLink],
      ['dir-symlink', path.join(repoLink, 'scripts', scriptName)],
    ]) {
      const res = spawnSync(process.execPath, [target, '--help'], { encoding: 'utf8', env: CLEAN_ENV });
      assert.equal(res.status, 0, `${scriptName} (${mode}): ${res.stderr}`);
      assert.ok(res.stdout.includes(usageNeedle), `${scriptName} (${mode}) must invoke main() and print usage, got: ${JSON.stringify(res.stdout)}`);
    }
  }

  // Caught runner error in eval-live-adapter.mjs main() must emit structured JSON payload and set exitCode=1 (no ReferenceError).
  const adapterRes = spawnSync(
    process.execPath,
    [path.join(repoLink, 'scripts', 'eval-live-adapter.mjs'), '--task-id', 'j1-rust-slice-tokens', '--journey', 'J1', '--binary', path.join(dir, 'missing-alan'), '--candidate-sha', SHA_A],
    { encoding: 'utf8', env: { ...CLEAN_ENV, ALAN_EVAL_ACCOUNT: 'chatgpt-main', ALAN_EVAL_REMAINING_BUDGET_USD: '5' } },
  );
  assert.equal(adapterRes.status, 1, adapterRes.stderr);
  assert.doesNotMatch(adapterRes.stderr, /ReferenceError/);
  const parsed = JSON.parse(adapterRes.stdout.trim());
  assert.equal(parsed.status, 'fail');
  assert.ok(typeof parsed.failure_reason === 'string' && parsed.failure_reason.length > 0);
});
