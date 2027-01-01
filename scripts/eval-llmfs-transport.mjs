// Alan-native `/mnt/llm` aP Unix-socket transport for `scripts/eval-live-adapter.mjs`.
// Routes live eval LLM calls through the running Alan OS Host's `/mnt/llm/accounts/<account>/call/<model>`
// clone/data/events fileserver so credentials stay inside Alan's CredentialBackend and never enter JS env vars.
// Pure Node 24 ESM (node:* built-ins only, zero npm deps, zero Python).
import fs from 'node:fs';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import readline from 'node:readline';
import { StringDecoder } from 'node:string_decoder';

const WRITE_CHUNK_BYTES = 64 * 1024;
const MAX_RESPONSE_BYTES = 8_000_000;
const VALID_REASONING_EFFORTS = new Set(['low', 'medium', 'high', 'xhigh']);

export function assertSafeApWalkComponent(label, value) {
  const s = typeof value === 'string' ? value : '';
  if (!s || s === '.' || s === '..' || /[\/\\\0\r\n]/.test(s)) {
    throw new Error(`Invalid aP walk component for ${label}: '${String(value ?? '')}'`);
  }
  return s;
}

export function defaultAlanApSocketPath(
  env = process.env,
  platform = process.platform,
  uid = typeof process.getuid === 'function' ? process.getuid() : null,
) {
  if (env.ALAN_EVAL_AP_SOCKET?.trim()) {
    return path.resolve(env.ALAN_EVAL_AP_SOCKET.trim());
  }
  if (env.ALAN_AP_SOCKET?.trim()) {
    return path.resolve(env.ALAN_AP_SOCKET.trim());
  }
  const canonicalRoot =
    platform === 'darwin'
      ? path.join(os.homedir(), 'Library', 'Application Support', 'Alan', 'run')
      : env.XDG_RUNTIME_DIR?.trim()
        ? path.join(env.XDG_RUNTIME_DIR.trim(), 'alan', 'run')
        : path.join(env.TMPDIR?.trim() || os.tmpdir(), `alan-os-${uid ?? 0}`, 'run');
  if (env.ALAN_INSTANCE_RUNTIME_DIR?.trim()) {
    const rtDir = path.resolve(env.ALAN_INSTANCE_RUNTIME_DIR.trim());
    const hasDirectEndpointFiles =
      rtDir === canonicalRoot ||
      fs.existsSync(path.join(rtDir, 'namespace.ap.sock')) ||
      fs.existsSync(path.join(rtDir, 'host.json')) ||
      fs.existsSync(path.join(rtDir, 'host.lock'));
    return hasDirectEndpointFiles
      ? path.join(rtDir, 'namespace.ap.sock')
      : path.join(rtDir, 'Alan OS', 'namespace.ap.sock');
  }
  return path.join(canonicalRoot, 'namespace.ap.sock');
}

export function encodeLlmFsModelComponent(model) {
  return String(model ?? '')
    .trim()
    .replace(/%/g, '%25')
    .replace(/\//g, '%2F');
}

function normalizeMessageText(content) {
  if (typeof content === 'string') return content;
  if (Array.isArray(content)) {
    return content
      .map((part) => {
        if (typeof part === 'string') return part;
        if (part && typeof part.text === 'string') return part.text;
        return '';
      })
      .join('');
  }
  return '';
}

function parseJsonArgumentsObject(raw) {
  if (raw && typeof raw === 'object' && !Array.isArray(raw)) return raw;
  if (typeof raw !== 'string' || !raw.trim()) return {};
  try {
    const parsed = JSON.parse(raw);
    return parsed && typeof parsed === 'object' ? parsed : { value: parsed };
  } catch {
    return { raw };
  }
}

// Translate an OpenAI Chat Completions request payload into Alan's strict
// `WireRequestDocV2` (`crates/llmfs/src/request_wire.rs`, deny_unknown_fields).
export function buildLlmFsRequestDoc(openAiBody, { reasoningEffort = null, defaultMaxTokens = 8192 } = {}) {
  const parsed = typeof openAiBody === 'string' ? JSON.parse(openAiBody) : openAiBody;
  if (!parsed || typeof parsed !== 'object') {
    throw new Error('Invalid OpenAI request payload for /mnt/llm transport');
  }

  const systemParts = [];
  const messages = [];
  for (const msg of parsed.messages ?? []) {
    const rawRole = String(msg?.role ?? '').toLowerCase();
    const content = normalizeMessageText(msg?.content);
    if (rawRole === 'system' || rawRole === 'developer') {
      if (content) systemParts.push(content);
      continue;
    }
    const role = rawRole === 'assistant' || rawRole === 'tool' || rawRole === 'context' ? rawRole : 'user';
    const wireMsg = { role, content };
    const thinking =
      typeof msg?.reasoning_content === 'string'
        ? msg.reasoning_content
        : typeof msg?.thinking === 'string'
          ? msg.thinking
          : null;
    if (thinking) wireMsg.thinking = thinking;
    if (Array.isArray(msg?.tool_calls) && msg.tool_calls.length > 0) {
      wireMsg.tool_calls = msg.tool_calls.map((tc) => {
        const fn = tc?.function ?? tc;
        const entry = {
          name: String(fn?.name ?? ''),
          arguments: parseJsonArgumentsObject(fn?.arguments),
        };
        if (typeof tc?.id === 'string' && tc.id.trim()) entry.id = tc.id.trim();
        return entry;
      });
    }
    if (typeof msg?.tool_call_id === 'string' && msg.tool_call_id.trim()) {
      wireMsg.tool_call_id = msg.tool_call_id.trim();
    }
    messages.push(wireMsg);
  }

  if (messages.length === 0) {
    messages.push({ role: 'user', content: systemParts.shift() ?? '' });
  }

  const doc = {
    version: 2,
    messages,
  };
  if (systemParts.length > 0) {
    doc.system = systemParts.join('\n\n');
  }
  if (Array.isArray(parsed.tools) && parsed.tools.length > 0) {
    doc.tools = parsed.tools.map((tool) => {
      const fn = tool?.function ?? tool;
      return {
        name: String(fn?.name ?? ''),
        description: String(fn?.description ?? ''),
        parameters:
          fn?.parameters && typeof fn.parameters === 'object'
            ? fn.parameters
            : { type: 'object', properties: {} },
      };
    });
  }
  if (typeof parsed.temperature === 'number' && Number.isFinite(parsed.temperature)) {
    doc.temperature = parsed.temperature;
  }
  const requestedOut = Number(parsed.max_tokens ?? parsed.max_completion_tokens);
  doc.max_tokens =
    Number.isInteger(requestedOut) && requestedOut > 0 ? requestedOut : defaultMaxTokens;

  const rawEffort = String(reasoningEffort ?? parsed.reasoning_effort ?? '')
    .trim()
    .toLowerCase();
  if (VALID_REASONING_EFFORTS.has(rawEffort)) {
    doc.reasoning = { effort: rawEffort };
  }

  return doc;
}

export function normalizeOpenAiFinishReason(finishReason, hasToolCalls = false) {
  const raw = typeof finishReason === 'string' ? finishReason.trim() : '';
  if (!raw) return hasToolCalls ? 'tool_calls' : 'stop';
  const lower = raw.toLowerCase();
  if (lower === 'tool_calls' || lower === 'tool_use') return 'tool_calls';
  if (lower === 'length' || lower === 'max_tokens' || lower === 'max_output_tokens') return 'length';
  if (lower === 'content_filter' || lower === 'safety' || lower === 'recitation') return 'content_filter';
  if (lower === 'stop' || lower === 'end_turn' || lower === 'completed' || lower === 'stop_sequence') {
    return hasToolCalls ? 'tool_calls' : 'stop';
  }
  return raw;
}

// Reassemble `WireStreamEventV1` records from `/mnt/llm/.../events` into an
// OpenAI Chat Completions JSON or SSE payload compatible with `Observer.generate()`.
export function assembleOpenAiResponseFromLlmFsEvents(events, { stream = false, model = 'deepseek/deepseek-v4.1-flash' } = {}) {
  let text = '';
  let thinking = '';
  let finishReason = null;
  let responseId = 'llmfs-gen';
  let usage = null;
  let sawDone = false;
  const toolCallsByIndex = new Map();
  const hasBilledActivity = () => Boolean(text || thinking || toolCallsByIndex.size > 0 || usage);

  for (const ev of events ?? []) {
    if (!ev || typeof ev !== 'object') continue;
    if (ev.rejected) {
      return { ok: false, error: 'llmfs generation rejected', transientStatus: 429, unbilled: !hasBilledActivity() };
    }
    if (ev.aborted) {
      return { ok: false, error: 'llmfs generation aborted', transientStatus: null, unbilled: false };
    }
    if (typeof ev.error === 'string' && ev.error.trim()) {
      const msg = ev.error.trim();
      // Match production sanitized `crates/llm/src/failure.rs` tags first, then raw HTTP fallback.
      if (msg === 'stream_error:rate_limit' || /\b429\b|rate[-_ ]?limit|too many requests/i.test(msg)) {
        return { ok: false, error: msg, transientStatus: 429, unbilled: !hasBilledActivity() };
      }
      if (msg === 'stream_error:timeout' || /\b408\b|timeout|timed out/i.test(msg)) {
        return { ok: false, error: msg, transientStatus: 504, unbilled: false };
      }
      if (msg === 'stream_error:connect') {
        return { ok: false, error: msg, transientStatus: 502, unbilled: false };
      }
      if (
        msg === 'stream_error:unavailable' ||
        msg === 'stream_error:closed' ||
        msg === 'stream_error:body' ||
        /\b(500|502|503|504)\b|overloaded|temporarily|connection reset/i.test(msg)
      ) {
        return { ok: false, error: msg, transientStatus: 503, unbilled: false };
      }
      return { ok: false, error: msg, transientStatus: null, unbilled: false };
    }
    if (ev.done === true) sawDone = true;
    if (typeof ev.text === 'string') text += ev.text;
    if (typeof ev.thinking === 'string') thinking += ev.thinking;
    if (typeof ev.finish_reason === 'string' && ev.finish_reason) finishReason = ev.finish_reason;
    if (typeof ev.provider_response_id === 'string' && ev.provider_response_id) {
      responseId = ev.provider_response_id;
    }
    if (ev.usage && typeof ev.usage === 'object') {
      usage = ev.usage;
    }
    if (ev.tool_call && typeof ev.tool_call === 'object') {
      const idx = Number.isInteger(ev.tool_call.index) ? ev.tool_call.index : toolCallsByIndex.size;
      const cur = toolCallsByIndex.get(idx) ?? { index: idx, id: null, name: '', args: '' };
      if (typeof ev.tool_call.id === 'string' && ev.tool_call.id) cur.id = ev.tool_call.id;
      if (typeof ev.tool_call.name === 'string' && ev.tool_call.name) cur.name = ev.tool_call.name;
      if (typeof ev.tool_call.arguments_delta === 'string') cur.args += ev.tool_call.arguments_delta;
      if (typeof ev.tool_call.arguments === 'string') cur.args = ev.tool_call.arguments;
      toolCallsByIndex.set(idx, cur);
    }
  }

  if (!sawDone) {
    return {
      ok: false,
      error: 'llmfs event stream ended without terminal done record',
      transientStatus: 503,
      unbilled: false,
    };
  }

  const toolCalls = [...toolCallsByIndex.values()]
    .sort((a, b) => a.index - b.index)
    .map((tc, idx) => ({
      index: idx,
      id: tc.id || `call_llmfs_${idx}`,
      type: 'function',
      function: {
        name: tc.name,
        arguments: tc.args && tc.args.trim() ? tc.args : '{}',
      },
    }));

  const normalizedFinish = normalizeOpenAiFinishReason(finishReason, toolCalls.length > 0);
  const hasValidUsage =
    Number.isInteger(usage?.prompt_tokens) &&
    usage.prompt_tokens >= 0 &&
    Number.isInteger(usage?.completion_tokens) &&
    usage.completion_tokens >= 0;
  const openAiUsage = hasValidUsage
    ? {
        prompt_tokens: usage.prompt_tokens,
        completion_tokens: usage.completion_tokens,
        total_tokens: usage.prompt_tokens + usage.completion_tokens,
        ...(typeof usage?.cost_usd === 'number' && Number.isFinite(usage.cost_usd) ? { cost: usage.cost_usd } : {}),
      }
    : null;

  const created = Math.floor(Date.now() / 1000);
  if (stream) {
    const delta = { role: 'assistant' };
    if (text) delta.content = text;
    if (thinking) delta.reasoning_content = thinking;
    if (toolCalls.length > 0) delta.tool_calls = toolCalls;
    const contentChunk = {
      id: responseId,
      object: 'chat.completion.chunk',
      created,
      model,
      choices: [{ index: 0, delta, finish_reason: null }],
    };
    const finalChunk = {
      id: responseId,
      object: 'chat.completion.chunk',
      created,
      model,
      choices: [{ index: 0, delta: {}, finish_reason: normalizedFinish }],
      ...(openAiUsage ? { usage: openAiUsage } : {}),
    };
    return {
      ok: true,
      rawText: `data: ${JSON.stringify(contentChunk)}\n\ndata: ${JSON.stringify(finalChunk)}\n\ndata: [DONE]\n\n`,
      usage: openAiUsage,
    };
  }

  const message = {
    role: 'assistant',
    content: text || (toolCalls.length > 0 ? null : ''),
  };
  if (thinking) message.reasoning_content = thinking;
  if (toolCalls.length > 0) {
    message.tool_calls = toolCalls.map(({ id, type, function: fn }) => ({ id, type, function: fn }));
  }
  const response = {
    id: responseId,
    object: 'chat.completion',
    created,
    model,
    choices: [{ index: 0, message, finish_reason: normalizedFinish }],
    ...(openAiUsage ? { usage: openAiUsage } : {}),
  };
  return {
    ok: true,
    rawText: JSON.stringify(response),
    usage: openAiUsage,
  };
}

// Execute one generation through Alan OS Host's `/mnt/llm/accounts/<account>/call/<model>`
// over the local `aP` Unix domain socket (`namespace.ap.sock`).
export async function invokeLlmFsGeneration({
  socketPath,
  account,
  model,
  doc,
  timeoutSeconds = 120,
  maxResponseBytes = MAX_RESPONSE_BYTES,
}) {
  const safeAccount = assertSafeApWalkComponent('account', account);
  const safeModel = assertSafeApWalkComponent('model', encodeLlmFsModelComponent(model));
  const deadlineMs = Date.now() + Math.max(5_000, Math.ceil(timeoutSeconds * 1000));
  const remainingMs = () => Math.max(100, deadlineMs - Date.now());

  const sock = net.createConnection(socketPath);
  await new Promise((resolve, reject) => {
    const timer = setTimeout(() => {
      sock.destroy();
      reject(Object.assign(new Error(`aP socket connect timeout: ${socketPath}`), { code: 'ETIMEDOUT' }));
    }, Math.min(5_000, remainingMs()));
    sock.once('connect', () => {
      clearTimeout(timer);
      resolve();
    });
    sock.once('error', (err) => {
      clearTimeout(timer);
      reject(err);
    });
  });

  const rl = readline.createInterface({ input: sock });
  const pending = new Map();
  let nextTag = 1;
  let nextFid = 1;
  const openFids = [];

  const failPending = (err) => {
    for (const [, entry] of pending) {
      clearTimeout(entry.timer);
      entry.reject(err);
    }
    pending.clear();
  };

  rl.on('line', (line) => {
    if (!line.trim()) return;
    let frame;
    try {
      frame = JSON.parse(line);
    } catch (err) {
      failPending(new Error(`Malformed aP wire frame: ${err.message}`));
      return;
    }
    const entry = pending.get(frame.tag);
    if (!entry) return;
    pending.delete(frame.tag);
    clearTimeout(entry.timer);
    if (frame.status === 'ok') {
      entry.resolve(frame.response);
    } else {
      entry.reject(Object.assign(new Error(`aP error: ${frame.code}`), { apCode: frame.code }));
    }
  });
  sock.on('error', (err) => failPending(err));
  sock.on('close', () => failPending(Object.assign(new Error('aP socket closed'), { code: 'ECONNRESET' })));

  const rpc = (request) =>
    new Promise((resolve, reject) => {
      if (Date.now() >= deadlineMs) {
        reject(Object.assign(new Error('llmfs generation timed out'), { name: 'TimeoutError' }));
        return;
      }
      const tag = nextTag++;
      const timer = setTimeout(() => {
        pending.delete(tag);
        reject(Object.assign(new Error(`aP request timed out on ${request.op}`), { name: 'TimeoutError' }));
      }, remainingMs());
      pending.set(tag, { resolve, reject, timer });
      sock.write(JSON.stringify({ tag, request }) + '\n');
    });

  let submitted = false;
  let stagedFid;
  try {
    // 1. LocalAttachment handshake: 4-byte BE length + {"op":"attach_client"}
    const hsBytes = Buffer.from(JSON.stringify({ op: 'attach_client' }), 'utf8');
    const lenPrefix = Buffer.alloc(4);
    lenPrefix.writeUInt32BE(hsBytes.length, 0);
    sock.write(Buffer.concat([lenPrefix, hsBytes]));

    const baseNames = ['mnt', 'llm', 'accounts', safeAccount, 'call', safeModel];

    // 2. Allocate generation via `clone`
    const cloneFid = nextFid++;
    await rpc({ op: 'walk', fid: 0, newfid: cloneFid, names: [...baseNames, 'clone'] });
    openFids.push(cloneFid);
    await rpc({ op: 'open', fid: cloneFid, mode: 'read_write' });
    const cloneRead = await rpc({ op: 'read', fid: cloneFid, offset: 0, count: 4096 });
    const genId = assertSafeApWalkComponent('genId', Buffer.from(cloneRead.data).toString('utf8').trim());

    // 3. Write WireRequestDocV2 to `<genId>/data` in 64 KiB chunks and commit on clunk.
    // On startup rejection (e.g. HTTP 429/503), `stream_single()` appends the terminal
    // error event to `<genId>/events` before returning `ErrorCode::Io`/`NoAccess` on clunk,
    // so recover terminal events before propagating a commit failure.
    const dataFid = nextFid++;
    await rpc({ op: 'walk', fid: 0, newfid: dataFid, names: [...baseNames, genId, 'data'] });
    openFids.push(dataFid);
    stagedFid = dataFid;
    await rpc({ op: 'open', fid: dataFid, mode: 'write' });
    const docBytes = Buffer.from(JSON.stringify(doc), 'utf8');
    for (let offset = 0; offset < docBytes.length;) {
      const slice = docBytes.subarray(offset, Math.min(docBytes.length, offset + WRITE_CHUNK_BYTES));
      const { count } = await rpc({ op: 'write_v2', fid: dataFid, offset, data: [...slice] });
      if (!Number.isInteger(count) || count <= 0 || count > slice.length) {
        throw new Error('invalid aP document write count');
      }
      offset += count;
    }
    let commitErr = null;
    submitted = true;
    try {
      await rpc({ op: 'clunk', fid: dataFid });
    } catch (err) {
      if (err?.apCode) {
        commitErr = err;
      } else {
        throw err;
      }
    } finally {
      const idx = openFids.indexOf(dataFid);
      if (idx !== -1) openFids.splice(idx, 1);
    }

    // 4. Stream `<genId>/events` until terminal record (`done` / `error` / `aborted` / `rejected`)
    const events = [];
    try {
      const eventsFid = nextFid++;
      await rpc({ op: 'walk', fid: 0, newfid: eventsFid, names: [...baseNames, genId, 'events'] });
      openFids.push(eventsFid);
      await rpc({ op: 'open', fid: eventsFid, mode: 'read' });

      const decoder = new StringDecoder('utf8');
      let readOffset = 0;
      let totalBytes = 0;
      let carry = '';
      let finished = false;
      while (!finished) {
        const res = await rpc({ op: 'read', fid: eventsFid, offset: readOffset, count: 65536 });
        if (!Array.isArray(res.data) || res.data.length === 0) break;
        totalBytes += res.data.length;
        if (totalBytes > maxResponseBytes) {
          throw new Error('response too large');
        }
        readOffset += res.data.length;
        carry += decoder.write(Buffer.from(res.data));
        const lines = carry.split('\n');
        carry = lines.pop() ?? '';
        for (const line of lines) {
          if (!line.trim()) continue;
          const ev = JSON.parse(line);
          events.push(ev);
          if (ev.done || ev.error || ev.aborted || ev.rejected) {
            finished = true;
          }
        }
      }
      carry += decoder.end();
      if (carry.trim()) {
        events.push(JSON.parse(carry.trim()));
      }
    } catch (readErr) {
      if (commitErr) throw commitErr;
      throw readErr;
    }
    if (commitErr && !events.some((ev) => ev && (ev.done || ev.error || ev.aborted || ev.rejected))) {
      throw commitErr;
    }
    return events;
  } catch (err) {
    if (err && typeof err === 'object' && !submitted) {
      err.unbilledPreSubmit = true;
    }
    throw err;
  } finally {
    for (const fid of [...openFids].reverse()) {
      try {
        if (!sock.destroyed && sock.writable) {
          await Promise.race([
            rpc({ op: fid === stagedFid ? 'discard' : 'clunk', fid }),
            new Promise((r) => setTimeout(r, 500)),
          ]);
        }
      } catch {
        // Best-effort cleanup on socket teardown.
      }
    }
    rl.close();
    sock.destroy();
  }
}

// Read one small non-secret JSON document from `/mnt/llm/accounts/<account>/<file>`
// (e.g. `info`, `cooldown`, `quota`) over the local `aP` Unix domain socket.
export async function readLlmFsAccountJson({
  socketPath,
  account,
  file,
  timeoutSeconds = 5,
  maxBytes = 65536,
}) {
  const safeAccount = assertSafeApWalkComponent('account', account);
  const safeFile = assertSafeApWalkComponent('file', file);
  const deadlineMs = Date.now() + Math.max(1_000, Math.ceil(timeoutSeconds * 1000));
  const remainingMs = () => Math.max(100, deadlineMs - Date.now());

  const sock = net.createConnection(socketPath);
  await new Promise((resolve, reject) => {
    const timer = setTimeout(() => {
      sock.destroy();
      reject(Object.assign(new Error(`aP socket connect timeout: ${socketPath}`), { code: 'ETIMEDOUT' }));
    }, Math.min(2_000, remainingMs()));
    sock.once('connect', () => {
      clearTimeout(timer);
      resolve();
    });
    sock.once('error', (err) => {
      clearTimeout(timer);
      reject(err);
    });
  });

  const rl = readline.createInterface({ input: sock });
  const pending = new Map();
  let nextTag = 1;
  let openFid = null;

  const failPending = (err) => {
    for (const [, entry] of pending) {
      clearTimeout(entry.timer);
      entry.reject(err);
    }
    pending.clear();
  };

  rl.on('line', (line) => {
    if (!line.trim()) return;
    let frame;
    try {
      frame = JSON.parse(line);
    } catch (err) {
      failPending(new Error(`Malformed aP wire frame: ${err.message}`));
      return;
    }
    const entry = pending.get(frame.tag);
    if (!entry) return;
    pending.delete(frame.tag);
    clearTimeout(entry.timer);
    if (frame.status === 'ok') entry.resolve(frame.response);
    else entry.reject(Object.assign(new Error(`aP error: ${frame.code}`), { apCode: frame.code }));
  });
  sock.on('error', (err) => failPending(err));
  sock.on('close', () => failPending(Object.assign(new Error('aP socket closed'), { code: 'ECONNRESET' })));

  const rpc = (request) =>
    new Promise((resolve, reject) => {
      if (Date.now() >= deadlineMs) {
        reject(Object.assign(new Error('llmfs account read timed out'), { name: 'TimeoutError' }));
        return;
      }
      const tag = nextTag++;
      const timer = setTimeout(() => {
        pending.delete(tag);
        reject(Object.assign(new Error(`aP request timed out on ${request.op}`), { name: 'TimeoutError' }));
      }, remainingMs());
      pending.set(tag, { resolve, reject, timer });
      sock.write(JSON.stringify({ tag, request }) + '\n');
    });

  try {
    const hsBytes = Buffer.from(JSON.stringify({ op: 'attach_client' }), 'utf8');
    const lenPrefix = Buffer.alloc(4);
    lenPrefix.writeUInt32BE(hsBytes.length, 0);
    sock.write(Buffer.concat([lenPrefix, hsBytes]));

    const fid = 1;
    await rpc({ op: 'walk', fid: 0, newfid: fid, names: ['mnt', 'llm', 'accounts', safeAccount, safeFile] });
    openFid = fid;
    await rpc({ op: 'open', fid, mode: 'read' });

    const chunks = [];
    let offset = 0;
    while (offset < maxBytes) {
      const res = await rpc({ op: 'read', fid, offset, count: Math.min(65536, maxBytes - offset) });
      if (!Array.isArray(res.data) || res.data.length === 0) break;
      chunks.push(Buffer.from(res.data));
      offset += res.data.length;
    }
    return JSON.parse(Buffer.concat(chunks).toString('utf8'));
  } finally {
    if (openFid !== null && !sock.destroyed && sock.writable) {
      try {
        await Promise.race([rpc({ op: 'clunk', fid: openFid }), new Promise((r) => setTimeout(r, 300))]);
      } catch {
        // Best-effort cleanup on socket teardown.
      }
    }
    rl.close();
    sock.destroy();
  }
}

export function createLlmFsChat(
  { account, model, socketPath, reasoningEffort },
  invokeImpl = invokeLlmFsGeneration,
  spendTracker = null,
  { TransientUpstream, defaultModel = 'deepseek/deepseek-v4.1-flash', defaultMaxOutput = 8192 } = {},
) {
  return async function llmfsChat(_key, body, timeoutSeconds) {
    let stream = false;
    let maxTokens = defaultMaxOutput;
    try {
      const parsed = JSON.parse(body);
      if (parsed && typeof parsed === 'object') {
        stream = Boolean(parsed.stream);
        const requestedOut = Number(parsed.max_tokens ?? parsed.max_completion_tokens);
        if (Number.isInteger(requestedOut) && requestedOut > 0) maxTokens = requestedOut;
      }
    } catch {
      // Handled by buildLlmFsRequestDoc below.
    }
    const doc = buildLlmFsRequestDoc(body, { reasoningEffort, defaultMaxTokens: maxTokens });
    const reserveMicroUsd = spendTracker
      ? spendTracker.reserve(Buffer.byteLength(JSON.stringify(doc)), doc.max_tokens)
      : 0;
    let events;
    try {
      events = await invokeImpl({
        socketPath,
        account,
        model,
        doc,
        timeoutSeconds: timeoutSeconds ?? 120,
      });
    } catch (err) {
      if (TransientUpstream && err instanceof TransientUpstream) throw err;
      const code = err?.code ?? err?.apCode ?? '';
      if (err?.name === 'TimeoutError' || code === 'ETIMEDOUT') {
        throw TransientUpstream ? new TransientUpstream(504) : err;
      }
      if (['ECONNRESET', 'ECONNREFUSED', 'ENOENT'].includes(code)) {
        if (spendTracker && ['ECONNREFUSED', 'ENOENT'].includes(code)) {
          spendTracker.releaseUnbilled(reserveMicroUsd);
        }
        throw TransientUpstream ? new TransientUpstream(502) : err;
      }
      if (
        spendTracker &&
        err?.unbilledPreSubmit === true &&
        ['no_access', 'not_found'].includes(String(code).toLowerCase())
      ) {
        spendTracker.releaseUnbilled(reserveMicroUsd);
      }
      throw err;
    }

    const assembled = assembleOpenAiResponseFromLlmFsEvents(events, { stream, model: defaultModel });
    if (!assembled.ok) {
      if (spendTracker && assembled.unbilled) {
        spendTracker.releaseUnbilled(reserveMicroUsd);
      }
      if (assembled.transientStatus && TransientUpstream) {
        throw new TransientUpstream(assembled.transientStatus);
      }
      throw new Error(`llmfs generation failed: ${assembled.error}`);
    }
    if (spendTracker) {
      spendTracker.settle(reserveMicroUsd, assembled.usage);
    }
    return assembled.rawText;
  };
}
