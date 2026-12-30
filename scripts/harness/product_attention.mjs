// Only the model is scripted. The Host, project workflows, GUI worker and inbox CLI are real.
import assert from "node:assert/strict";
import { exec, mkdir, scoped } from "./common.mjs";
import { Lab, Offline } from "./delivery_lab.mjs";
import { frame, reply, tool } from "./joint_provider.mjs";

class Decisions extends Offline {
  received = [];
  decisions = 0;
  simulate(data, phase) {
    if (!data.tools?.length) return frame(data, phase, reply('{"writes":[]}'));
    const messages = JSON.stringify(data.messages);
    const report = messages.match(/digest-for-(alpha|beta)/);
    if (report) return frame(data, phase, reply("Receipt " + report[1]));
    this.decisions++;
    assert(!messages.includes("Unsent personal note"), "Root draft leaked to a project");
    const projects = ["alpha", "beta"].filter((name) => messages.includes("decision-for-" + name)
      || messages.includes("text-for-" + name) || messages.includes("follow-up-for-" + name));
    assert.equal(projects.length, 1, "request crossed projects");
    const [name] = projects;
    const followUp = messages.includes("follow-up-for-" + name);
    const id = followUp ? "follow-" + name : name;
    const result = data.messages.find((m) => m.role === "tool" && m.tool_call_id === id);
    if (messages.includes("text-for-" + name)) {
      if (!result) return frame(data, phase, { ...tool(id, "request_user_input", {
        title: "Title", prompt: "Same title?", questions: [
          { id: "title", label: "Title", prompt: "Title?", kind: "text", required: true },
        ],
      }), content: "Preparing " + name });
      const { title } = JSON.parse(result.content);
      this.received.push([name, title]);
      return frame(data, phase, reply(this.noFinal ? " " : name + " received " + title));
    }
    if (!result)
      return frame(data, phase, tool(id, "request_confirmation", {
        summary: followUp ? "Confirm changes" : "Review " + name,
        options: ["approve", "reject"],
      }));
    const { choice } = JSON.parse(result.content);
    this.received.push([name, choice]);
    return frame(data, phase, reply((followUp ? "Confirmed " : "Resolved ") + name + " " + choice));
  }
}

export async function attention(cli, tests, root) {
  mkdir(root);
  const inline = await exercise(cli, tests, root + "/inline", "inline");
  const noFinal = await exercise(cli, tests, root + "/no-final", "no-final");
  const unbound = await exercise(cli, tests, root + "/unbound", "unbound");
  return { ...await exercise(cli, tests, root + "/monitor"), inline, unbound, noFinal };
}

function exercise(cli, tests, root, inline) {
  return scoped(async (defer) => {
    mkdir(root);
    const lab = new Lab(defer, cli, root);
    const provider = new Decisions(root, root);
    provider.noFinal = inline === "no-final";
    await lab.boot(provider, { durable: true, separateStore: inline === "unbound" });
    const env = { ...lab.env, ALAN_ATTENTION_FIXTURE: lab.home, ALAN_FIXTURE_BOOT: lab.boot_id };
    if (inline) env.ALAN_INLINE_FIXTURE = inline;
    const opts = { env, cwd: lab.home, timeout: 90000 };
    const unread = (name) =>
      JSON.parse(lab.cli("project", "inbox", "--path", lab.home + "/" + name, "--json")).unread_count;
    for (const name of ["alpha", "beta"]) {
      const dir = lab.home + "/" + name;
      mkdir(dir);
      const { project_key } = JSON.parse(lab.cli("project", "bind", dir, "--json"));
      if (inline) continue;
      lab.cli("workflow", "init", name, "--project-key", project_key,
        "--prompt", "digest-for-" + name, "--schedule", "every 1h", "--timeout-secs", "30");
      // Two Alpha runs distinguish a single acknowledgement from --ack-all.
      const count = name === "alpha" ? 2 : 1;
      for (let i = 0; i < count; i++) await exec(cli, ["workflow", "run", name], opts);
      assert.equal(unread(name), count);
    }
    await exec(tests, ["--ignored", "--exact", "desktop::product_gate::attention::project_decisions"], opts);
    await provider.drain();
    if (inline === "unbound") {
      assert.deepEqual(provider.received, []);
      assert.equal(provider.decisions, 2);
      return { boot: lab.boot_id, withheld: 2 };
    }
    if (inline) {
      assert.deepEqual(provider.received.sort(), [["alpha", "Pine17"], ["beta", "Lake26"]]);
      assert.equal(provider.decisions, 4);
      return { decisions: provider.received, boot: lab.boot_id, total_calls: provider.calls };
    }
    assert.deepEqual(provider.received, [["beta", "reject"], ["alpha", "approve"], ["beta", "approve"], ["alpha", "reject"]]);
    assert.equal(provider.decisions, 8, "only one call per request and reply");
    assert.equal(unread("alpha"), 1);
    assert.equal(unread("beta"), 1);
    return { decisions: provider.received, acknowledged: 1, boot: lab.boot_id,
      decision_calls: provider.decisions, total_calls: provider.calls };
  });
}
