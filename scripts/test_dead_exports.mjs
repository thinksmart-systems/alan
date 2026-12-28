import { beforeEach, afterEach, test } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { spawnSync } from 'node:child_process';
import { analyzeWorkspace } from './check-dead-exports.mjs';

const script = fileURLToPath(new URL('./check-dead-exports.mjs', import.meta.url));
const demo = 'crates/demo/src/lib.rs';
const service =
  'pub struct Service;impl Service { pub async fn confirm_foo(&self,id:&str)->bool{!id.is_empty()} }';
let root;
beforeEach(() => {
  root = fs.mkdtempSync(path.join(os.tmpdir(), 'alan-exports-'));
});
afterEach(() => fs.rmSync(root, { recursive: true, force: true }));
function write(name, content) {
  const file = path.join(root, name);
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, content);
  return file;
}
function dead() {
  return analyzeWorkspace(root).violations.map((item) => [item.rel, item.symbol, item.kind]);
}

test('flags unwired pub async confirm function with only test callers', () => {
  write(
    demo,
    service +
      `
    #[cfg(test)]
    mod tests { use super::*; async fn only_in_test(s:&Service) { s.confirm_foo("req-1").await; } }`,
  );
  assert.deepEqual(dead(), [[demo, 'confirm_foo', 'fn']]);
  assert.deepEqual(analyzeWorkspace(root).allowlisted, []);
});

test('production method caller passes', () => {
  write(demo, service);
  write(
    'crates/cli/src/main.rs',
    'async fn run(svc:&demo::Service) { svc.confirm_foo("req-1").await; }',
  );
  assert.deepEqual(dead(), []);
});

test('cfg test and test-utils gated declarations are excluded', () => {
  write(
    demo,
    `
    #[cfg(test)] pub async fn confirm_foo() {}
    #[cfg(any(test, feature = "test-utils"))]
    #[derive(Debug, Default)] pub struct MemoryFakePlatform;
    #[cfg(test)] mod test_only { pub async fn approve_secret() {} }`,
  );
  assert.deepEqual(dead(), []);
});

test('comments, strings, reexports and self impls do not mask dead declarations', () => {
  const file = 'crates/demo/src/platform.rs';
  write(
    file,
    `
    /// In-memory fake MemoryDemoPlatform.
    pub struct MemoryDemoPlatform;
    impl Default for MemoryDemoPlatform {
        fn default() -> Self { MemoryDemoPlatform::new() }
    }
    impl MemoryDemoPlatform { pub fn new() -> Self { Self } }
    pub fn mention_in_string() -> &'static str { "MemoryDemoPlatform confirm_bar" }
    pub async fn confirm_bar() {}`,
  );
  write(demo, 'pub mod platform; pub use platform::{MemoryDemoPlatform, confirm_bar};');
  assert.deepEqual(dead(), [
    [file, 'MemoryDemoPlatform', 'type'],
    [file, 'confirm_bar', 'fn'],
  ]);
});

test('C ABI entrypoints require production calls or explicit exceptions', () => {
  const file = 'apps/alan-ios/src/lib.rs';
  write(
    file,
    '#[unsafe(no_mangle)]\npub unsafe extern "C" fn alan_ios_on_demo(ptr: *const u8) { let _ = ptr; }',
  );
  assert.deepEqual(dead(), [[file, 'alan_ios_on_demo', 'c_abi']]);
  const allow = write(
    'scripts/dead-export-allowlist.txt',
    file + '|alan_ios_on_demo|Invoked by iOS host delegate\n',
  );
  const result = analyzeWorkspace(root, allow);
  assert.deepEqual(result.violations, []);
  assert.equal(result.allowlisted.length, 1);
});

test('dead coordinator factory cannot mask a dead coordinator', () => {
  const engine = 'crates/engine/src/lib.rs',
    host = 'crates/host/src/lib.rs';
  write(engine, 'pub struct DemoCoordinator; impl DemoCoordinator { pub fn new() -> Self { Self } }');
  write(
    host,
    'use engine::DemoCoordinator; pub fn demo_coordinator() -> DemoCoordinator { DemoCoordinator::new() }',
  );
  assert.deepEqual(dead(), [
    [engine, 'DemoCoordinator', 'type'],
    [host, 'demo_coordinator', 'fn'],
  ]);
});

test('CLI rejects both dead exports and invalid or duplicate exceptions', () => {
  write(demo, 'pub async fn confirm_foo() {}\n');
  function run(...args) {
    const child = spawnSync(process.execPath, [script, '--root', root, ...args], { encoding: 'utf8' });
    assert.equal(child.status, 1);
    return child.stderr;
  }
  assert.match(run(), /confirm_foo/);
  assert.match(
    run('--allowlist', write('bad.txt', 'missing-pipes-line\n')),
    /expected `<rel_path>\|<symbol>\|<reason>`/,
  );
  assert.match(run('--allowlist', write('bad.txt', 'a|b|c\na|b|d\n')), /duplicate allowlist entry/);
});

test('nested comments, raw strings and integration tests do not count as production calls', () => {
  write(
    demo,
    `/* outer /* inner */ confirm_foo() */
    const DOC: &str = r###"🧪 confirm_foo() "###;
    pub fn confirm_foo() {}`,
  );
  for (const dir of ['tests', 'benches', 'examples', 'src/demo_tests']) {
    write('crates/demo/' + dir + '/caller.rs', 'fn call() { confirm_foo(); }');
  }
  write('crates/demo/src/foo.rs', '#![cfg(test)]\nfn call() { confirm_foo(); }');
  assert.deepEqual(dead(), [[demo, 'confirm_foo', 'fn']]);
  assert.equal(analyzeWorkspace(root).violations[0].line, 3);
});
