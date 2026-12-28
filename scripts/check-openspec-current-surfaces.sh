#!/usr/bin/env bash
set -euo pipefail
repo_root="${1:-$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)}"

exec node --input-type=module - "$repo_root" <<'JS'
import fs from 'node:fs';
import path from 'node:path';
import {execFile} from 'node:child_process';
import {promisify} from 'node:util';

const root = path.resolve(process.argv[2]);
const config = 'openspec/config.yaml';
const specs = 'openspec/specs';
const changes = 'openspec/changes';
const allowlistFile = 'scripts/openspec-current-surface-allowlist.txt';
const rules = ['proposal', 'design', 'specs', 'tasks'];
const purpose = /^TBD\s*-\s*created\s+by\s+archiving\s+change.*Update\s+Purpose\s+after\s+archive\.?$/i;
const deleted = /(?:^|\W)(?:clients\/apple\/alan-macos\/)?(?:Views\/Console|Controllers\/Console|Models\/Console|Services\/Daemon)(?:\W|$)|crates\/alan\/src\/(?:cli\/daemon\.rs|daemon(?:\W|$))|crates\/tui\/src\/daemon_client\.rs/i;
const bridgeId = /ShellContentInstance|GrooveMasterHostCompatibilityBridge|UPDFPreviewHostCompatibilityBridge|AlanVoiceHostCompatibilityBridge/i;
const bootstrap = /namespace[- ]bootstrap[\s-]+compatibility[\s-]+projection/i;
const verbs = 'add|adds|added|adding|introduce|introduces|introduced|introducing|' +
  'implement|implements|implemented|implementing|create|creates|created|creating|' +
  'use|uses|used|using|provide|provides|provided|providing|permit|permits|permitted|permitting|' +
  'allow|allows|allowed|allowing|authorize|authorizes|authorized|authorizing|' +
  'land|lands|landed|landing|schedule|schedules|scheduled|scheduling|' +
  'retain|retains|retained|retaining|keep|keeps|kept|keeping';
const subject = 'callback|dto|contentinstance|host[- ]action|host[- ]compatibility|compatibility';
const tail = '[^.;]*(bridge|facade|façade|projection|translation layer)';
const authorized = new RegExp('(^|\\W)(' + verbs + ')(\\W|$)[^.;]*(' + subject + '|event[- ]broadcast)' + tail, 'i');
const normative = new RegExp('(^|\\W)(shall|must|may|will)(\\W|$)[^.;]*(' + subject + ')' + tail, 'i');
const candidate = /Views\/Console|Controllers\/Console|Models\/Console|Services\/Daemon|crates\/alan\/src\/daemon|crates\/alan\/src\/cli\/daemon\.rs|daemon_client\.rs|ShellContentInstance|HostCompatibilityBridge|namespace[- ]bootstrap|callback|\bdtos?\b|ContentInstance|host[- ]action|compatibility|event[- ]broadcast/i;
const block = /^(#{1,6}\s|[-*]\s|[0-9]+\.\s)/;
const schemaWarning = /^warning:|unknown[\s-]+artifact|not\s+recognized/im;
const allowlist = new Map(), violations = [];
const read = file => fs.readFileSync(path.join(root, file), 'utf8');
const stat = file => fs.statSync(path.join(root, file), {throwIfNoEntry: false});
const entries = dir => stat(dir)?.isDirectory() ? fs.readdirSync(path.join(root, dir), {withFileTypes: true}) : [];
if (stat(allowlistFile)?.isFile()) {
  for (const line of read(allowlistFile).split(/\r?\n/)) {
    if (!line || line.startsWith('#')) continue;
    const [rule, file, literal] = line.toLowerCase().split('|', 3);
    if (!rule || !literal) continue;
    const key = rule + '|' + file;
    if (!allowlist.has(key)) allowlist.set(key, []);
    allowlist.get(key).push(literal);
  }
}
function report(rule, file, line, text) {
  const allowed = allowlist.get(rule + '|' + file.toLowerCase());
  if (!allowed?.some(literal => text.toLowerCase().includes(literal))) {
    violations.push(`${file}:${line}: [${rule}] ${text}`);
  }
}

if (!stat(config)?.isFile()) {
  violations.push('openspec/config.yaml:0: [missing-config] OpenSpec config is missing');
} else {
  let inRules = false;
  for (const [i, line] of read(config).split(/\r?\n/).entries()) {
    if (/^rules:\s*$/i.test(line)) { inRules = true; continue; }
    if (/^[^ \t#]/.test(line)) inRules = false;
    if (!inRules) continue;
    const key = line.match(/^\s+([\w-]+):\s*$/)?.[1];
    if (key && !rules.includes(key.toLowerCase())) report('unsupported-rule-key', config, i + 1, line);
  }
}

function* markdown(dir) {
  for (const entry of entries(dir)) {
    if (dir === changes && entry.name === 'archive') continue;
    const file = path.join(dir, entry.name);
    if (entry.isDirectory()) yield* markdown(file);
    else if (entry.isFile() && file.endsWith('.md')) yield file;
  }
}
for (const file of [...markdown(specs), ...markdown(changes)].sort()) {
  const text = read(file);
  const canonical = file.startsWith(specs + '/') && path.basename(file) === 'spec.md';
  const scan = candidate.test(text);
  if (!canonical && !scan) continue;
  let paragraph = '', start;
  function flush() {
    if (paragraph && !bridgeId.test(paragraph) &&
        (bootstrap.test(paragraph) || authorized.test(paragraph) || normative.test(paragraph))) {
      report('bridge-authorization', file, start, paragraph);
    }
    paragraph = '';
  }
  for (const [i, line] of text.split(/\r?\n/).entries()) {
    if (canonical && purpose.test(line)) report('purpose-placeholder', file, i + 1, line);
    if (!scan) continue;
    if (!line || block.test(line)) flush();
    if (!line) continue;
    if (!paragraph) start = i + 1;
    paragraph += (paragraph ? ' ' : '') + line.trimStart();
    if (deleted.test(line)) report('deleted-source-reference', file, i + 1, line);
    if (bridgeId.test(line)) report('bridge-identifier', file, i + 1, line);
  }
  flush();
}

if (process.env.OPEN_SPEC_CURRENT_SURFACE_SKIP_INSTRUCTIONS !== '1') {
  let change = process.env.OPEN_SPEC_CURRENT_SURFACE_CHANGE ?? 'clean-canonical-spec-debt';
  if (!stat(path.join(changes, change))?.isDirectory()) {
    change = entries(changes).filter(d => d.isDirectory() && d.name !== 'archive').map(d => d.name).sort()[0];
  }
  if (change) {
    const run = promisify(execFile);
    const errors = await Promise.all(rules.map(async rule => {
      try {
        const {stdout, stderr} = await run('openspec', ['instructions', rule, '--change', change, '--json'],
          {cwd: root, maxBuffer: 16 * 1024 ** 2});
        const output = (stdout + stderr).trim();
        if (schemaWarning.test(output)) return rule + ' instructions emitted a schema warning: ' + output;
      } catch (e) {
        if (e.code === 'ENOENT') return 'openspec CLI is required';
        return rule + ' instructions failed: ' + (e.stdout + e.stderr).trim();
      }
    }));
    for (const error of new Set(errors.filter(Boolean))) violations.push(config + ':0: [instruction-check] ' + error);
  }
}

if (violations.length) {
  console.error('OpenSpec current-surface violations:\n' + violations.join('\n') +
    '\n\nArchived changes are intentionally excluded. Remove current debt or add an exact, reasoned allowlist entry.');
  process.exitCode = 1;
} else console.log('OpenSpec current-surface guard passed');
JS
