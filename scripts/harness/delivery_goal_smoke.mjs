import assert from "node:assert/strict";
import { cli, temp, scoped, mkdir, write } from "./common.mjs";
import { Lab, Offline } from "./delivery_lab.mjs";
import { frame, reply } from "./joint_provider.mjs";
class ClaimSuccess extends Offline {
  checked = false;
  simulate(data) {
    if (data.tools?.length) {
      const messages = JSON.stringify(data.messages);
      assert(messages.includes("public objective") && !messages.includes("private-check"));
      this.checked = true;
    }
    return frame(data, "offline", reply("Finished"));
  }
}
export function smoke(binary) {
  return scoped(async (defer) => {
    const d = temp(defer),
      lab = new Lab(defer, binary, d),
      fake = new ClaimSuccess(d, d);
    await lab.boot(fake);
    const sessions = [];
    for (const name of ["grantone", "granttwo"]) {
      const files = d + "/" + name;
      mkdir(files);
      write(files + "/config.json", '{"wrong":1}');
      const [target, call] = await lab.start(name, files);
      lab.ownerFixture(target, "grant");
      sessions.push(call);
    }
    const checks = [{ kind: "json_equals", pointer: "/private-check", value: 1 }];
    const input = JSON.stringify({
      objective: "public objective",
      artifacts: [{ path: "config.json", checks }],
    });
    const { id, revision } = JSON.parse(lab.cli("goal", "create", "grantone", { input }));
    const submit = (i = 0) =>
      sessions[i]("submit", { intent: "force_agent", prompt: "Inspect objective", goal: { id, revision } });
    assert((await submit(1)).isError);
    async function turn() {
      const s = await submit();
      assert(!s.isError);
      const result = await lab.wait(sessions[0], s.submission_id);
      assert(result.turn_status === "completed" && fake.checked);
      return result.artifact_check;
    }
    assert.equal((await turn()).accepted, false);
    write(d + "/grantone/config.json", '{"private-check":1}');
    assert.equal((await turn()).accepted, true);
    assert(JSON.parse(lab.cli("goal", "show", id)).last_check.accepted);
    const pending = await submit();
    lab.cli("goal", "revise", id, "1", { input });
    const verdict = (await lab.wait(sessions[0], pending.submission_id)).artifact_check;
    assert(verdict.error_code === "GOAL_CHECK_UNAVAILABLE" && !verdict.accepted);
    assert((await submit()).isError);
    for (const session of sessions) assert((await session("stop")).stopped);
  });
}
if (import.meta.main) {
  process.umask(0o077);
  await smoke(cli([], [], 1)._[0]);
  console.log("PASS");
}
