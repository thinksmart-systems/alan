import { test } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { execFileSync, spawnSync } from 'node:child_process';

const guard = fileURLToPath(new URL('./check-no-python.mjs', import.meta.url));
const env = Object.fromEntries(Object.entries(process.env).filter(([name]) => !name.startsWith('GIT_')));
for (const checkout of [false, true]) {
  test('runtime guard checks ' + (checkout ? 'a checkout' : 'a Git-free staged snapshot'), (t) => {
    const root = fs.mkdtempSync(path.join(os.tmpdir(), 'alan-runtime-check-'));
    t.after(() => fs.rmSync(root, { recursive: true, force: true }));
    if (checkout) execFileSync('git', ['init', '-q', root], { env });
    function write(file, text) {
      fs.mkdirSync(path.dirname(path.join(root, file)), { recursive: true });
      fs.writeFileSync(path.join(root, file), text, { mode: 0o755 });
    }
    const run = () => spawnSync(process.execPath, [guard, root], { env, encoding: 'utf8' });
    const name = 'python3';
    write('crates/commands.rs', `classify("${name} -m pytest"); match cmd { "python" => (), _ => () }`);
    write('openspec/changes/archive/example/tool.py', 'historical evidence');
    write('docs/example.md', 'Example: ' + name + ' example.py');
    write('scripts/run.sh', 'node scripts/run.mjs\n');
    const clean = run();
    assert.equal(clean.status, 0, clean.stderr);
    const forbidden = {
      'requirements-dev.txt': 'foo',
      'tool/pyproject.toml': '[project]',
      'tool/install.sh': 'pip3 install bar',
      'tool/Makefile': 'verify:\n\tpytest',
      'web/package.json': JSON.stringify({ scripts: { test: 'echo ok && python3 tests.py' } }),
      'new.py': '# source',
      'new.pyi': '# typed stub',
      'scripts/run.sh': `value="$(${name} -c example)"`,
      'scripts/fixture': `#!/usr/bin/env ${name}\n`,
      'scripts/worker.mjs': `spawnSync("${name}", []);`,
      justfile: `test:\n    exec ${name} -B tool.py`,
      '.github/workflows/ci.yml': `    run: ${name} tool.py`,
      'crates/runtime.rs': `std::process::Command::new(\n"/usr/bin/${name}"\n)`,
      'crates/embedded.rs': `let script = "#!/usr/bin/env ${name}\\n";`,
    };
    for (const [file, text] of Object.entries(forbidden)) write(file, text);
    const blocked = run();
    assert.equal(blocked.status, 1);
    for (const file of Object.keys(forbidden))
      assert(blocked.stderr.includes(file + ':'), blocked.stderr);
  });
}
