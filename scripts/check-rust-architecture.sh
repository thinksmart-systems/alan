#!/usr/bin/env bash
set -euo pipefail
export LC_ALL=C
cd "$(dirname "${BASH_SOURCE[0]}")/.."

exec node --input-type=module - "${1:-}" <<'JS'
import fs from 'node:fs';
import path from 'node:path';
import {execFileSync, spawnSync} from 'node:child_process';

const baseline = 'scripts/rust-dependency-baseline.txt';
const mode = process.argv[2];
const forbidden = ['alan-agent-engine', 'alan-agent-protocol', 'alan-llm', 'alan-tools',
  'reqwest', 'ratatui', 'crossterm'];
const runtime = /alan_agent_engine|alan_agent_protocol|agent_capability|ViewModel|renderer_host/;
const err = text => { console.error('error: ' + text); process.exitCode = 1; };
const stopOnFailure = () => { if (process.exitCode) process.exit(1); };

function metadata(manifest) {
  const args = ['metadata', '--locked', '--no-deps', '--format-version', '1'];
  if (manifest) args.push('--manifest-path', manifest);
  for (const extra of [['--offline'], []]) {
    const result = spawnSync('cargo', [...args, ...extra], {encoding: 'utf8', maxBuffer: 64 * 1024 ** 2});
    if (result.error) throw result.error;
    if (result.status === 0) return JSON.parse(result.stdout);
    if (!extra.length) {
      err('cargo metadata failed: ' + result.stderr.trim());
      stopOnFailure();
    }
  }
}

function normal(pkg) {
  return [...new Set((pkg?.dependencies ?? []).filter(dep => dep.kind == null).map(dep => dep.name))].sort();
}
function compare(name, pkg, expected) {
  const actual = normal(pkg).filter(dep => /^alan(?:-|$)/.test(dep)).join(' ');
  if (actual !== expected) err(`${name} normal Alan dependencies\n  expected: ${expected || '<none>'}\n  actual:   ${actual || '<none>'}`);
}
function checkGui() {
  const manifest = 'apps/alan-gui/Cargo.toml';
  if (!fs.existsSync(manifest)) return;
  const pkg = metadata(manifest).packages.find(p => p.name === 'alan-gui');
  compare('alan-gui', pkg, 'alan-agent-protocol alan-ap alan-shell alan-sysfs');
}
function checkComp() {
  const manifest = 'apps/alan-comp/Cargo.toml';
  if (!fs.existsSync(manifest)) return;
  const pkg = metadata(manifest).packages.find(p => p.name === 'alan-comp');
  compare('alan-comp', pkg, 'alan-ap alan-sysfs');
}

function parseBaseline(text) {
  const entries = new Map();
  let prev = '';
  for (const [index, line] of text.split(/\r?\n/).entries()) {
    if (!line.trim() || line.trimStart().startsWith('#')) continue;
    const parts = line.split('|');
    if (parts.length !== 2) {
      err(`dependency baseline line ${index + 1} must contain exactly one | separator`);
      continue;
    }
    const [pkg, raw] = parts;
    if (!/^alan(?:-[a-z0-9-]+)?$/.test(pkg)) err(`dependency baseline line ${index + 1} has invalid package ${pkg}`);
    if (prev && pkg <= prev) err('dependency baseline packages must be unique and sorted: ' + pkg);
    prev = pkg;
    if (/^ | $|  /.test(raw)) err(`dependency baseline for ${pkg} has invalid spacing`);
    const deps = raw.split(' ').filter(Boolean);
    for (const [i, dep] of deps.entries()) {
      if (dep === 'alan') err(pkg + ' cannot accept the root alan composition crate as a dependency');
      else if (!/^alan-[a-z0-9-]+$/.test(dep)) err(`dependency baseline for ${pkg} has invalid dependency ${dep}`);
      if (i && dep <= deps[i - 1]) err(`dependencies for ${pkg} must be unique and sorted: ${dep}`);
    }
    entries.set(pkg, deps);
  }
  stopOnFailure();
  return entries;
}

if (mode === '--gui-only') {
  checkGui();
  stopOnFailure();
  console.log('Rust architecture dependency gate passed (alan-gui).');
  process.exit(0);
}
if (mode === '--comp-only') {
  checkComp();
  stopOnFailure();
  console.log('Rust architecture dependency gate passed (alan-comp).');
  process.exit(0);
}

const entries = parseBaseline(fs.readFileSync(baseline, 'utf8'));
const gitDir = process.env.ALAN_QUALITY_GIT_DIR;
const git = gitDir ? ['--git-dir=' + gitDir] : [];
const rawRef = process.env.ALAN_QUALITY_BASE_REF;
const base = !rawRef || /^0{40}$/.test(rawRef) ? 'HEAD' : rawRef;
const hasObject = name => spawnSync('git', [...git, 'cat-file', '-e', name], {stdio: 'ignore'}).status === 0;
if (!hasObject(base + '^{commit}')) {
  err('Rust dependency ratchet base is not a commit: ' + base);
  stopOnFailure();
}
if (hasObject(base + ':' + baseline)) {
  const previous = parseBaseline(execFileSync('git', [...git, 'show', base + ':' + baseline], {encoding: 'utf8'}));
  const exceptions = new Set(['alan|alan-terminal-ui', 'alan-os-host|alan-tools', 'alan-os-host|alan-agent-protocol',
    'alan-os-host|alan-branchfs', 'alan-app-sdk|alan-ap', 'alan-guest-mount|alan-ap',
    'alan-sysfs|alan-ap', 'alan-service-manager|alan-sysfs']);
  for (const [pkg, deps] of entries) {
    for (const dep of deps) {
      if (!exceptions.has(pkg + '|' + dep) && !previous.get(pkg)?.includes(dep)) {
        err(`Rust dependency allowance expanded: ${pkg} -> ${dep}`);
      }
    }
  }
  stopOnFailure();
} else console.log(`Rust dependency ratchet baseline established relative to ${base}.`);

const meta = metadata();
const ids = new Set(meta.workspace_members);
const packages = new Map(meta.packages.filter(pkg => ids.has(pkg.id)).map(pkg => [pkg.name, pkg]));
const expected = [...entries.keys()].sort().join('\n');
const actual = [...packages.keys()].sort().join('\n');
if (expected !== actual) err('Rust architecture inventory does not cover the complete workspace\n' +
  '  expected inventory:\n' + expected + '\n  actual workspace:\n' + actual);
for (const [name, deps] of entries) compare(name, packages.get(name), deps.join(' '));
const kernelDeps = normal(packages.get('alan-kernel'));
for (const dep of forbidden) if (kernelDeps.includes(dep)) err('alan-kernel must not depend on ' + dep);

const hits = [];
function scan(dir) {
  if (!fs.existsSync(dir)) return;
  for (const entry of fs.readdirSync(dir, {withFileTypes: true})) {
    const file = path.join(dir, entry.name);
    if (entry.isDirectory()) scan(file);
    else if (entry.isFile()) {
      for (const [i, line] of fs.readFileSync(file, 'utf8').split('\n').entries()) {
        if (runtime.test(line)) hits.push(`${file}:${i + 1}:${line.trimEnd()}`);
      }
    }
  }
}
scan('crates/kernel/src');
if (hits.length) {
  console.error(hits.sort().join('\n'));
  err('alan-kernel source references a forbidden runtime or renderer concept');
}
checkGui();
checkComp();
stopOnFailure();
console.log('Rust architecture dependency gate passed.');
JS
