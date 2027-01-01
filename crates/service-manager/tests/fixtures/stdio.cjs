#!/usr/bin/env node
// Shared source for single-file packages staged by the service-manager tests.
const fs = require('node:fs');
const { createInterface } = require('node:readline');
const { setTimeout: delay } = require('node:timers/promises');

function serve(handler, input = process.stdin, output = process.stdout) {
  // Independent dispatch lets an event read wait while a writer commits.
  createInterface({ input }).on('line', async line => {
    if (!line.trim()) return;
    const result = await handler(JSON.parse(line));
    if (result) output.write(JSON.stringify(result) + '\n');
  });
}

function serveAp(files, input, output) {
  const names = Object.keys(files);
  const listing = Buffer.from(names.join('\n'));
  const nodes = new Map([['', { data: listing, path: 1, kind: 'dir' }]]);
  names.forEach((name, i) => nodes.set(name, { path: i + 2, ...files[name] }));
  const fids = new Map([[0, { name: '' }]]);
  const writable = mode => mode === 'write' || mode === 'read_write';
  const qid = node => ({ kind: node.kind ?? 'file', path: node.path, version: node.version?.() ?? 0 });
  serve(async ({ request: req, tag }) => {
    const { fid, op, mode, offset, count, names = [], newfid } = req;
    const ok = payload => ({ status: 'ok', tag, response: { op, ...payload } });
    const error = code => ({ status: 'error', tag, code });
    const handle = fids.get(fid);
    if (!handle) return error('not_found');
    const node = nodes.get(handle.name);
    switch (op) {
      case 'walk': {
        if (fids.has(newfid)) return error('bad_request');
        const name = names.length === 0 ? handle.name : handle.name === '' && names.length === 1 ? names[0] : null;
        if (!nodes.has(name)) return error('not_found');
        fids.set(newfid, { name, buffer: Buffer.alloc(0) });
        return ok({ qid: qid(nodes.get(name)) });
      }
      case 'stat':
        return ok({ stat: { name: handle.name, qid: qid(node),
          length: node.length?.() ?? node.data.length, executable: false, writable: Boolean(node.commit) } });
      case 'open':
        if (mode !== 'read' && !node.commit && handle.name) return error('no_access');
        handle.mode = mode;
        return ok({ qid: qid(node) });
      case 'read': {
        const data = node.read ? await node.read(offset) : node.data;
        return ok({ data: [...data.subarray(offset, offset + count)] });
      }
      case 'write_v2': {
        if (!node.commit || !writable(handle.mode)) return error('no_access');
        if (handle.failed || !Number.isSafeInteger(offset) || offset < 0 || offset + req.data.length > 64 * 1024 * 1024) {
          handle.failed = true;
          return error('bad_request');
        }
        const bytes = Buffer.from(req.data);
        if (offset + bytes.length > handle.buffer.length) {
          const next = Buffer.alloc(offset + bytes.length);
          handle.buffer.copy(next);
          handle.buffer = next;
        }
        bytes.copy(handle.buffer, offset);
        handle.written = true;
        return ok({ op: 'write', count: bytes.length });
      }
      case 'discard':
        if (fid !== 0) fids.delete(fid);
        return ok();
      case 'clunk':
        if (fid !== 0) fids.delete(fid);
        if (handle.failed) return error('bad_request');
        if (handle.written && node.commit && writable(handle.mode)) {
          const failure = await node.commit(handle.buffer);
          if (failure) return error(failure);
        }
        return ok();
      default: return error('unsupported');
    }
  }, input, output);
}

function statusFile(name, value, ctl = false) {
  const nodes = { [name]: { data: Buffer.from(JSON.stringify(value)) } };
  if (ctl) nodes.ctl = { data: Buffer.alloc(0), commit: () => {} };
  serveAp(nodes);
}

function probe(url) {
  const proxy = process.env.HTTP_PROXY;
  const target = new URL(url);
  return new Promise((resolve, reject) => {
    const request = require('node:http').get(new URL(proxy), {
      path: target.href, headers: { Host: target.host }, agent: false,
    }, response => {
      let body = '';
      response.setEncoding('utf8');
      response.on('data', chunk => { body += chunk; });
      response.on('end', () => resolve({
        status: response.statusCode, policy: response.headers['x-alan-network-policy'], proxy, body,
      }));
    });
    request.setTimeout(5000, () => request.destroy(new Error('proxy timeout')));
    request.on('error', reject);
  });
}

function serveMcp(name, tool, description, call, protocolVersion = '2024-11-05') {
  serve(async ({ method, id, params }) => {
    if (id === undefined) return;
    let result = {};
    if (method === 'initialize') {
      result = { protocolVersion, capabilities: { tools: {} }, serverInfo: { name, version: '1.0.0' } };
    } else if (method === 'tools/list') {
      result = { tools: [{ name: tool, description, inputSchema: { type: 'object', properties: {} } }] };
    } else if (method === 'tools/call' && call) {
      result = { content: [{ type: 'text', text: JSON.stringify(await call(params.arguments)) }] };
    }
    return { jsonrpc: '2.0', id, result };
  });
}
