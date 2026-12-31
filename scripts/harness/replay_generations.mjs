// Independent recovery replay on three reviewed CLI artifacts. No model account.
// node scripts/harness/replay_generations.mjs A SHA_A B SHA_B C SHA_C
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { hashFile, scoped, stop, temp } from "./common.mjs";
import { Observer } from "./joint_provider.mjs";
import { observe, run, TASKS } from "./joint_recovery.mjs";

process.umask(0o077);
const args = process.argv.slice(2);
assert.equal(args.length, 6, "supply three pairs of CLI path and reviewed SHA-256");
const builds = [0, 2, 4].map((i) => ({ binary: fs.realpathSync(args[i]), sha: args[i + 1] }));
assert.equal(new Set(builds.map((b) => b.sha)).size, 3, "expected three distinct builds");
function verify({ binary, sha }) {
  assert.equal(hashFile(binary), sha, "CLI changed");
}
builds.forEach(verify);

for (const [name, task] of Object.entries(TASKS)) {
  await scoped(async (cleanup) => {
    // Match joint_recovery’s short socket paths. Keep verifier logs outside the Host home.
    const home = temp(cleanup, "alan-", "/tmp");
    const log = temp(cleanup, "alan-replay-", "/tmp");
    const project = path.join(home, "project");
    fs.mkdirSync(project);
    const obs = new Observer(log, project, task, null);
    const boots = new Set();
    // The original CLI owns the control-plane grant operations throughout.
    // Each successive MCP controller must resume the previous one's work.
    await run(builds[0].binary, obs, home, async (_, defer, cli, launch) => {
      let pair;
      await observe(obs, defer, async (method, input) => {
        if (!pair) {
          assert.equal(method, "start");
          const build = builds[boots.size];
          assert(build, "unexpected extra boot");
          verify(build);
          pair = launch(build.binary);
        }
        const result = await pair[1](method, input);
        if (method === "start" && !result.isError) {
          assert(result.boot_id && !boots.has(result.boot_id), "expected a fresh Host");
          boots.add(result.boot_id);
        }
        if (method === "stop" && !result.isError) {
          assert(result.stopped);
          await stop(pair[0]);
          assert.equal(pair[0].exitCode, 0, "controller did not drain");
          pair = undefined;
        }
        return result;
      }, cli);
      assert.equal(pair, undefined);
    });
    assert.equal(boots.size, builds.length);
    obs.remaining();
    assert(!obs.error);
    assert(["B", "inspect"].every((phase) => obs.post_compaction.has(phase)));
    builds.forEach(verify);
    console.log(JSON.stringify({ name, boots: [...boots], builds: builds.map((b) => b.sha) }));
  });
}
