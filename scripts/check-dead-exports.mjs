#!/usr/bin/env node
// Fast source-level reachability guard for high-risk Rust public exports.
// Keep offsets stable through every pass so diagnostics use original line numbers.
import fs from 'node:fs';
import path from 'node:path';
import { parseArgs } from 'node:util';
import { fileURLToPath, pathToFileURL } from 'node:url';

const declaration =
  /\bpub\s+(?:(?:async\s+)?(?:unsafe\s+)?fn\s+((?:approve|deny|confirm|release|can_resolve)_\w+|\w*_coordinator)|(?:unsafe\s+)?extern\s+"C"\s+fn\s+(\w+)|(?:struct|enum)\s+(Memory\w*(?:Platform|Bridge)|\w*Coordinator))\b/g;
const testAttr =
  /^#\[\s*(?:cfg\s*\(\s*(?:test|any\s*\([^)]*\btest\b[^)]*\))\s*\)|(?:[A-Za-z_]\w*::)*test(?:\s*\([^)]*\))?)\s*\]$/;
const innerTest = /#!\[\s*cfg\s*\(\s*(?:test|any\s*\([^)]*\btest\b[^)]*\))\s*\)\s*\]/;
const imports = /(?:^|[;{}])[ \t]*(?:pub(?:\([\w:, \t]*\))?[ \t]+)?use\b/gm;
const nonCode =
  /\/\/[^\n]*|\/\*|(?<!\w)[bc]?r(#*)"[\s\S]*?"\1|(?<!\w)[bc]?"(?:\\.|[^"\\])*"|(?<!\w)b?'(?:\\(?:x[0-9a-fA-F]{2}|u\{[0-9a-fA-F_]+\}|.)|[^'\\\n])'/g;
const spaces = (text) => text.replace(/[^\n]/g, ' ');

function blank(code, spans) {
  if (!spans.length) return code;
  let result = '',
    pos = 0;
  for (const [start, end] of spans.sort((a, b) => a[0] - b[0])) {
    if (end <= pos) continue;
    if (start > pos) result += code.slice(pos, start);
    result += spaces(code.slice(Math.max(pos, start), end));
    pos = end;
  }
  return result + code.slice(pos);
}

function stripLiterals(code) {
  const spans = [];
  let match;
  while ((match = nonCode.exec(code))) {
    // Keep C ABI signatures intact. Consume nested block comments as a
    // single token, ignoring quote characters and line markers inside them.
    if (match[0] === '"C"') continue;
    if (match[0] === '/*') {
      let i = nonCode.lastIndex,
        depth = 1;
      while (depth && i < code.length) {
        if (code.startsWith('/*', i)) {
          depth++;
          i += 2;
        } else if (code.startsWith('*/', i)) {
          depth--;
          i += 2;
        } else i++;
      }
      nonCode.lastIndex = i;
    }
    spans.push([match.index, nonCode.lastIndex]);
  }
  return blank(code, spans);
}

function matchingEnd(code, pos, open, close) {
  let depth = 0;
  for (let i = pos; i < code.length; i++) {
    if (code[i] === open) depth++;
    else if (code[i] === close && --depth === 0) return i + 1;
  }
  return code.length;
}

function bodyStart(code, pos) {
  let paren = 0,
    bracket = 0;
  for (let i = pos; i < code.length; i++) {
    switch (code[i]) {
      case '(':
        paren++;
        break;
      case ')':
        if (paren) paren--;
        break;
      case '[':
        bracket++;
        break;
      case ']':
        if (bracket) bracket--;
        break;
      case '{':
      case ';':
        if (!paren && !bracket) return i;
    }
  }
  return code.length;
}
function itemEnd(code, pos) {
  const start = bodyStart(code, pos);
  return code[start] === '{' ? matchingEnd(code, start, '{', '}') : Math.min(start + 1, code.length);
}

function production(raw) {
  const code = stripLiterals(raw);
  if (innerTest.test(code)) return spaces(code);
  const spans = [];
  let i = code.indexOf('#[');
  while (i !== -1) {
    const start = i;
    let test = false;
    while (code.startsWith('#[', i)) {
      const end = matchingEnd(code, i + 1, '[', ']');
      if (testAttr.test(code.slice(i, end))) test = true;
      i = end;
      while (i < code.length && /\s/.test(code[i])) i++;
    }
    if (test) {
      i = itemEnd(code, i);
      spans.push([start, i]);
    }
    i = code.indexOf('#[', i);
  }
  return blank(code, spans);
}

function withoutImports(code) {
  const spans = [];
  for (const match of code.matchAll(imports)) {
    const end = code.indexOf(';', match.index + match[0].length);
    if (end !== -1) spans.push([match.index + Number(/[;{}]/.test(match[0][0])), end + 1]);
  }
  return blank(code, spans);
}

function allowlist(file) {
  const entries = new Map();
  if (!file || !fs.existsSync(file)) return entries;
  for (const [i, raw] of fs.readFileSync(file, 'utf8').split('\n').entries()) {
    const line = raw.trim();
    if (!line || line.startsWith('#')) continue;
    const [name, symbol, ...tail] = line.split('|');
    const reason = tail.join('|').trim();
    if (!name.trim() || !symbol?.trim() || !reason) {
      throw new Error(file + ':' + (i + 1) + ': expected `<rel_path>|<symbol>|<reason>`');
    }
    const key = name.trim() + '|' + symbol.trim();
    if (entries.has(key))
      throw new Error(file + ':' + (i + 1) + ': duplicate allowlist entry for ' + key);
    entries.set(key, reason);
  }
  return entries;
}

function* rustFiles(root, dir) {
  if (!fs.existsSync(path.join(root, dir))) return;
  for (const entry of fs.readdirSync(path.join(root, dir), { withFileTypes: true })) {
    const name = entry.name,
      rel = path.join(dir, name);
    if (entry.isDirectory()) {
      if (!/^(target|\.git|node_modules|tests|benches|examples)$|_tests?$/.test(name))
        yield* rustFiles(root, rel);
    } else if (
      entry.isFile() &&
      name.endsWith('.rs') &&
      !/^(?:tests\.rs|tests?_)|_(?:tests?|tests_extra)\.rs$/.test(name)
    ) {
      yield rel;
    }
  }
}

export function analyzeWorkspace(root, exceptions) {
  const allowed = allowlist(exceptions);
  const files = new Map(),
    functions = [],
    types = [];
  for (const dir of ['crates', 'apps']) {
    for (const rel of rustFiles(root, dir)) {
      const raw = fs.readFileSync(path.join(root, rel), 'utf8');
      const file = { raw, excluded: [] };
      files.set(rel, file);
      if (!/^(?:crates\/[^/]+|apps\/alan-(?:gui|ios|comp))\/src\//.test(rel) || !/\bpub\b/.test(raw))
        continue;
      const code = (file.code = production(raw));
      for (const m of code.matchAll(declaration)) {
        const kind = m[1] ? 'fn' : m[2] ? 'c_abi' : 'type';
        const item = {
          rel,
          line: code.slice(0, m.index).split('\n').length,
          symbol: m[1] || m[2] || m[3],
          kind,
          span: [m.index, itemEnd(code, m.index)],
        };
        (kind === 'type' ? types : functions).push(item);
      }
    }
  }
  function* relevant(decls) {
    if (!decls.length) return;
    const names = [...new Set(decls.map((d) => d.symbol))];
    const any = new RegExp('\\b(?:' + names.join('|') + ')\\b', 'g');
    for (const [rel, file] of files) {
      if (!file.raw.match(any)) continue;
      const code = (file.callers ??= withoutImports(file.code ?? production(file.raw)));
      yield { rel, code, any };
    }
  }

  // Imports and fn declarations are not calls.
  const called = new Set();
  for (const { code, any } of relevant(functions)) {
    const calls = code.replace(/\bfn\s+[A-Za-z_]\w*\b/g, spaces);
    for (const name of calls.match(any) ?? []) called.add(name);
  }
  const dead = functions.filter((d) => !called.has(d.symbol));
  for (const item of dead) files.get(item.rel).excluded.push(item.span);

  // Exclude factories with no production callers, each type's own declaration
  // and all of its impl blocks, including Default and other trait impls.
  const used = new Set();
  for (const { rel, code, any } of relevant(types)) {
    const base = blank(code, files.get(rel).excluded);
    for (const name of new Set(base.match(any) ?? [])) {
      const word = new RegExp('\\b' + name + '\\b');
      const spans = types.filter((d) => d.rel === rel && d.symbol === name).map((d) => d.span);
      for (const m of base.matchAll(/\bimpl\b/g)) {
        const pos = bodyStart(base, m.index);
        if (base[pos] === '{' && word.test(base.slice(m.index, pos))) {
          spans.push([m.index, matchingEnd(base, pos, '{', '}')]);
        }
      }
      if (word.test(blank(base, spans))) used.add(name);
    }
  }
  dead.push(...types.filter((d) => !used.has(d.symbol)));
  const violations = [],
    allowlisted = [];
  for (const item of dead.sort(
    (a, b) => a.rel.localeCompare(b.rel) || a.line - b.line || a.symbol.localeCompare(b.symbol),
  )) {
    (allowed.has(item.rel + '|' + item.symbol) ? allowlisted : violations).push(item);
  }
  return { violations, allowlisted };
}

function main() {
  const { values: args } = parseArgs({
    options: {
      root: { type: 'string' },
      allowlist: { type: 'string' },
      verbose: { type: 'boolean' },
      help: { type: 'boolean' },
    },
  });
  if (args.help)
    return console.log('check-dead-exports.mjs [--root DIR] [--allowlist FILE] [--verbose]');
  const root = args.root ?? fileURLToPath(new URL('../', import.meta.url));
  const start = performance.now();
  const { violations, allowlisted } = analyzeWorkspace(
    root,
    args.allowlist ?? path.join(root, 'scripts/dead-export-allowlist.txt'),
  );
  if (args.verbose)
    for (const d of allowlisted) console.log(`allowlisted: ${d.rel}:${d.line}: ${d.symbol} (${d.kind})`);
  if (violations.length) {
    console.error('error: found high-risk `pub` export(s) with zero non-test production callers:');
    for (const d of violations) console.error(`  - ${d.rel}:${d.line}: \`${d.symbol}\` (${d.kind})`);
    console.error(
      'hint: wire a production caller, gate behind `#[cfg(any(test, feature = "test-utils"))]`, or justify explicitly in `scripts/dead-export-allowlist.txt`.',
    );
    process.exitCode = 1;
  } else {
    console.log(
      `Dead-export reachability check passed (${allowlisted.length} allowlisted, ${((performance.now() - start) / 1000).toFixed(2)}s).`,
    );
  }
}

if (process.argv[1] && pathToFileURL(process.argv[1]).href === import.meta.url) {
  try {
    main();
  } catch (e) {
    console.error('error:', e.message);
    process.exitCode = 1;
  }
}
