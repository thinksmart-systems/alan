import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

const scripts = fileURLToPath(
  new URL('../crates/agent-engine/skills/swebench/scripts/', import.meta.url),
);

test('SWE-bench external CLI, report, preflight and failure propagation', (t) => {
  const root = mkdtempSync(join(tmpdir(), 'alan-eval with spaces-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const predictions = join(root, 'predictions.jsonl');
  const bin = join(root, 'swebench');
  writeFileSync(predictions, '{"instance_id":"task"}\n');
  writeFileSync(join(root, 'docker'), '#!/bin/sh\n[ "$1" = info ]\n', { mode: 0o755 });
  writeFileSync(
    bin,
    `#!/bin/sh
set -eu
[ "$1" = eval ]
if [ "$2" = --help ]; then exit 0; fi
[ "$2" = princeton-nlp/SWE-bench_Lite ]
[ "$3" = --predictions ] && [ "$4" = "$PWD/predictions.jsonl" ]
[ "$5" = --workers ] && [ "$6" = 2 ]
[ "$7" = --run-id ]
if [ "$8" = fail ]; then exit 17; fi
echo '{"task":{"resolved":true}}' >"model.$8.json"
`,
    { mode: 0o755 },
  );
  const run = (file, ...args) =>
    spawnSync('bash', [join(scripts, file), ...args], {
      encoding: 'utf8',
      env: { ...process.env, PATH: root + ':' + process.env.PATH, ALAN_SWEBENCH_BIN: bin },
    });
  const setup = run('setup_swebench_harness_env.sh');
  assert.equal(setup.status, 0, setup.stderr);
  assert.match(setup.stdout, /^export ALAN_SWEBENCH_BIN=/);
  for (const [id, code, result] of [
    ['success', 0, 'all_resolved'],
    ['fail', 17, 'failed_to_run'],
    ['absent', 1, 'preflight_failed'],
  ]) {
    const cli = id === 'absent' ? bin + '.missing' : bin;
    const score = run(
      'score_swebench_predictions.sh',
      predictions,
      '--run-id',
      id,
      '--max-workers',
      '2',
      '--swebench-bin',
      cli,
    );
    assert.equal(score.status, code, score.stderr);
    const manifest = JSON.parse(readFileSync(join(root, 'official_harness_run.json'), 'utf8'));
    assert.equal(manifest.overall_status, result);
    assert.equal(manifest.exit_code, code);
  }
});
