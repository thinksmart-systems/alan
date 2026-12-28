#!/usr/bin/env node
// Read-only MCP example. An explicit notes root is mandatory.
import fs from 'node:fs';
import path from 'node:path';
import { createInterface } from 'node:readline';

const MAX_READ_BYTES = 262144;
const tools = [
  {
    name: 'list_notes',
    description: 'List Markdown (.md) notes under the explicitly mounted notes directory.',
    inputSchema: {
      type: 'object',
      properties: {
        notes_dir: {
          type: 'string',
          description: 'Optional explicit directory path (defaults to NOTES_DIR env var when set).',
        },
        subdir: {
          type: 'string',
          description: 'Optional relative subdirectory inside notes_dir.',
        },
        limit: {
          type: 'integer',
          minimum: 1,
          maximum: 500,
          description: 'Maximum number of notes to return (default 100).',
        },
      },
      additionalProperties: false,
    },
  },
  {
    name: 'search_notes',
    description: 'Search Markdown notes by case-insensitive keyword across filenames and contents.',
    inputSchema: {
      type: 'object',
      properties: {
        query: {
          type: 'string',
          description: 'Search query text.',
        },
        notes_dir: {
          type: 'string',
          description: 'Optional explicit directory path (defaults to NOTES_DIR env var when set).',
        },
        limit: {
          type: 'integer',
          minimum: 1,
          maximum: 100,
          description: 'Maximum matching notes to return (default 20).',
        },
      },
      required: ['query'],
      additionalProperties: false,
    },
  },
  {
    name: 'read_note',
    description: 'Read a single Markdown note by relative path inside notes_dir.',
    inputSchema: {
      type: 'object',
      properties: {
        path: {
          type: 'string',
          description: 'Relative path to the Markdown note inside notes_dir.',
        },
        notes_dir: {
          type: 'string',
          description: 'Optional explicit directory path (defaults to NOTES_DIR env var when set).',
        },
        max_bytes: {
          type: 'integer',
          minimum: 1,
          maximum: MAX_READ_BYTES,
          description: 'Maximum bytes to read (default 65536).',
        },
      },
      required: ['path'],
      additionalProperties: false,
    },
  },
];

function requireInput(ok, message) {
  if (!ok) throw new Error(message);
}
function within(root, file) {
  const relative = path.relative(root, file);
  return relative !== '..' && !relative.startsWith('../') && !path.isAbsolute(relative);
}
const isNote = (file) => ['.md', '.markdown'].includes(path.extname(file).toLowerCase());
function directory(name, label) {
  const info = fs.lstatSync(name, { throwIfNoEntry: false });
  requireInput(!info?.isSymbolicLink(), label + ' must not be a symlink');
  requireInput(info?.isDirectory(), label + ' does not exist or is not a directory: ' + name);
  return fs.realpathSync(name);
}
function notesRoot({ notes_dir: argument }) {
  const env = process.env.NOTES_DIR?.trim();
  requireInput(argument == null || typeof argument === 'string', 'notes_dir must be a string path');
  const requested = argument?.trim();
  requireInput(
    env || requested,
    'explicit NOTES_DIR env var or notes_dir argument is required (zero ambient host access)',
  );
  const root = env && directory(env, 'NOTES_DIR');
  if (!requested) return root;
  const chosen = directory(path.resolve(root || process.cwd(), requested), 'notes_dir');
  requireInput(!root || within(root, chosen), 'notes_dir must stay within NOTES_DIR');
  return chosen;
}
function resolve(root, raw, dir) {
  requireInput(typeof raw === 'string' && raw.trim(), 'relative path must not be empty');
  const name = raw.trim();
  requireInput(!path.isAbsolute(name), 'path must be relative to notes_dir');
  let file = root;
  for (const part of name.split('/')) {
    requireInput(part !== '..', 'path traversal (`..`) is not permitted');
    file = path.join(file, part);
    const stat = fs.lstatSync(file, { throwIfNoEntry: false });
    requireInput(stat, 'note path not found: ' + name);
    requireInput(!stat.isSymbolicLink(), 'symlinks are not permitted inside notes path: ' + name);
  }
  file = fs.realpathSync(file);
  requireInput(within(root, file), 'resolved path escapes notes_dir');
  const stat = fs.statSync(file);
  requireInput(
    dir ? stat.isDirectory() : stat.isFile(),
    dir ? 'subdir is not a directory' : 'note path is not a regular file',
  );
  return file;
}
function collect(root, dir, files = []) {
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    if (entry.name.startsWith('.') || entry.isSymbolicLink()) continue;
    const file = path.join(dir, entry.name);
    if (!within(root, fs.realpathSync(file))) continue;
    if (entry.isDirectory()) collect(root, file, files);
    if (entry.isFile() && isNote(file)) files.push(path.relative(root, file));
  }
  return files;
}
function read(file, limit) {
  const fd = fs.openSync(file, fs.constants.O_RDONLY | fs.constants.O_NOFOLLOW);
  try {
    const size = fs.fstatSync(fd).size;
    const data = Buffer.alloc(Math.min(size, limit));
    const bytes = fs.readSync(fd, data, 0, data.length, 0);
    return { content: data.toString('utf8', 0, bytes), bytes, truncated: bytes < size };
  } finally {
    fs.closeSync(fd);
  }
}
function bounded(number, max, label) {
  requireInput(
    Number.isInteger(number) && number >= 1 && number <= max,
    label + ' must be an integer between 1 and ' + max,
  );
  return number;
}
function call(name, args) {
  const root = notesRoot(args);
  if (name === 'read_note') {
    const file = resolve(root, args.path, false);
    requireInput(isNote(file), 'only Markdown notes (.md, .markdown) can be read');
    const { max_bytes = 65536 } = args;
    return {
      path: path.relative(root, file),
      ...read(file, bounded(max_bytes, MAX_READ_BYTES, 'max_bytes')),
    };
  }
  if (name === 'list_notes') {
    const { subdir, limit = 100 } = args;
    requireInput(subdir == null || typeof subdir === 'string', 'subdir must be a string');
    const dir = subdir?.trim() ? resolve(root, subdir, true) : root;
    const all = collect(root, dir).sort();
    const notes = all.slice(0, bounded(limit, 500, 'limit')).map((relative) => {
      const file = path.join(root, relative);
      const lines = read(file, MAX_READ_BYTES).content.split(/\r?\n/, 16);
      const title = lines
        .map((line) =>
          line
            .trim()
            .match(/^#+\s*(.+)$/)?.[1]
            ?.trim(),
        )
        .find(Boolean);
      return { path: relative, size_bytes: fs.statSync(file).size, title: title?.slice(0, 160) || null };
    });
    return { notes, count: notes.length, truncated: all.length > limit };
  }
  requireInput(name === 'search_notes', 'unknown tool: ' + name);
  const { query, limit = 20 } = args;
  requireInput(typeof query === 'string' && query.trim(), 'query must be a non-empty string');
  bounded(limit, 100, 'limit');
  const matches = [],
    needle = query.trim().toLowerCase();
  for (const relative of collect(root, root).sort()) {
    if (matches.length === limit) break;
    if (relative.toLowerCase().includes(needle)) {
      matches.push({ path: relative, line: 0, snippet: relative });
      continue;
    }
    const file = path.join(root, relative);
    if (fs.statSync(file).size > 524288) continue;
    const lines = read(file, 524288).content.split(/\r?\n/);
    const i = lines.findIndex((s) => s.toLowerCase().includes(needle));
    if (i >= 0) {
      const s = lines[i].trim();
      matches.push({ path: relative, line: i + 1, snippet: s.length > 240 ? s.slice(0, 239) + '…' : s });
    }
  }
  return { query: query.trim(), matches, count: matches.length };
}
const send = (id, body) => process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id, ...body }) + '\n');
const error = (id, code, message) => send(id, { error: { code, message } });
const record = (v) => !!v && typeof v === 'object' && !Array.isArray(v);
for await (const line of createInterface({ input: process.stdin })) {
  if (!line.trim()) continue;
  let request;
  try {
    request = JSON.parse(line);
  } catch {
    error(null, -32700, 'Parse error');
    continue;
  }
  if (!record(request)) {
    error(null, -32600, 'Invalid Request: expected JSON object');
    continue;
  }
  const { id, method, params = {} } = request;
  if (id == null) continue;
  if (typeof method !== 'string') {
    error(id, -32600, 'Invalid Request: missing method');
    continue;
  }
  let result;
  if (method === 'initialize')
    result = {
      protocolVersion: '2025-03-26',
      capabilities: { tools: {} },
      serverInfo: { name: 'personal-notes-mcp', version: '0.1.0' },
    };
  else if (method === 'ping') result = {};
  else if (method === 'tools/list') result = { tools };
  else if (method === 'tools/call') {
    if (!record(params) || typeof params.name !== 'string' || !record(params.arguments ?? {})) {
      error(id, -32602, 'tools/call requires string name and object arguments');
      continue;
    }
    try {
      const data = call(params.name, params.arguments ?? {});
      result = {
        content: [{ type: 'text', text: JSON.stringify(data) }],
        structuredContent: data,
        isError: false,
      };
    } catch (err) {
      result = { content: [{ type: 'text', text: err.message }], isError: true };
    }
  } else {
    error(id, -32601, 'Method not found: ' + method);
    continue;
  }
  send(id, { result });
}
