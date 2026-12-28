#!/usr/bin/env node
// Check repository-owned executables. Commands supplied as data in interpreter
// policy tests and archived evidence do not make Alan depend on a runtime.
import fs from 'node:fs';
import path from 'node:path';
import { execFileSync } from 'node:child_process';

const root = path.resolve(process.argv[2] || '.');
const archived = (file) => file.startsWith('openspec/changes/archive/');

// Pre-commit can run in a checkout-index snapshot with no .git directory.
// Never fall back to the parent checkout or follow symlinks out of the tree.
function* snapshot(dir = '') {
  for (const entry of fs.readdirSync(path.join(root, dir), { withFileTypes: true })) {
    const file = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      if (
        !['.git', 'target', 'node_modules', '.worktrees'].includes(entry.name) &&
        !archived(file + '/')
      ) {
        yield* snapshot(file);
      }
    } else yield file;
  }
}

function files() {
  if (!fs.existsSync(path.join(root, '.git'))) return snapshot();
  return execFileSync('git', ['ls-files', '-z', '--cached', '--others', '--exclude-standard'], {
    cwd: root,
    encoding: 'utf8',
    maxBuffer: 64 * 1024 ** 2,
  })
    .split('\0')
    .filter(Boolean);
}

const executable = String.raw`(?:[\w./-]+/)?(?:python(?:[23](?:\.\d+)?)?|pypy[23]?|pip(?:[23x](?:\.\d+)?)?|pytest)`;
const shebang = new RegExp(String.raw`#![ \t]*(?:\S*\/env[ \t]+(?:-S[ \t]+)?)?${executable}\b`);
const rust = new RegExp(
  String.raw`(?:\bCommand\s*::\s*new\s*\(|\.args?\s*\(\s*&?\[?)\s*r?#*"${executable}"|include_(?:bytes|str)!\s*\(\s*"[^"]+\.py"`,
);
const js = new RegExp(String.raw`\b(?:spawn|execFile|exec)(?:Sync)?\s*\(\s*['"]${executable}(?=['"\s])`);
const shell = new RegExp(
  String.raw`(?:^|[;|&($]|(?:run|shell):)\s*(?:-\s+)?(?:(?:env|exec|sudo|if|then|while|do|time|command|[A-Za-z_]\w*=\S+)\s+)*['"]?${executable}(?=['"\s;|&)]|$)|\bactions/setup-python@`,
  'm',
);

let count = 0;
for (const file of files()) {
  if (archived(file)) continue;
  const full = path.join(root, file);
  const info = fs.lstatSync(full, { throwIfNoEntry: false });
  if (!info) continue;
  if (
    /\.(?:py|pyi|pyw|pyz)$/i.test(file) ||
    /(?:^|\/)(?:pyproject\.toml|requirements(?:[-_.][\w.-]+)?\.txt|Pipfile(?:\.lock)?|poetry\.lock|uv\.lock)$/i.test(
      file,
    )
  ) {
    console.error(file + ': repository Python source or dependency manifest is not allowed');
    count++;
    continue;
  }
  if (!info.isFile()) continue;
  const script =
    /(?:\.(?:sh|bash|zsh|ya?ml)|(?:^|\/)(?:justfile|Makefile))$/i.test(file) ||
    file.startsWith('.githooks/') ||
    info.mode & 0o111;
  const packageJson = path.basename(file) === 'package.json';
  const isRust = file.endsWith('.rs'),
    isJs = /\.[cm]?[jt]s$/.test(file);
  if (!script && !isRust && !isJs && !packageJson) continue;
  const source = fs.readFileSync(full, 'utf8');
  if (!/python|pypy|pip|pytest/.test(source)) continue;
  const packageScript =
    packageJson &&
    Object.values(JSON.parse(source).scripts ?? {}).find((command) => shell.test(command));
  if (packageScript) {
    console.error(file + ': direct Python dependency in package script');
    count++;
    continue;
  }
  const match =
    shebang.exec(source) ||
    (isRust && rust.exec(source)) ||
    (isJs && js.exec(source)) ||
    (script && !isJs && !isRust && shell.exec(source));
  if (match) {
    const line = source.slice(0, match.index).split('\n').length;
    console.error(`${file}:${line}: direct Python runtime dependency`);
    count++;
  }
}
if (count) process.exitCode = 1;
else console.log('Repository runtime dependency check passed.');
