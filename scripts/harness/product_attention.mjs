// Only the model is scripted. The Host, project workflows, GUI worker and inbox CLI are real.
import assert from "node:assert/strict";
import fs from "node:fs";
import { exec, mkdir, scoped, until } from "./common.mjs";
import { controller } from "./joint_recovery.mjs";
import { Lab, Offline } from "./delivery_lab.mjs";
import { frame, reply, tool } from "./joint_provider.mjs";

class Decisions extends Offline {
  received = [];
  decisions = 0;
  async simulate(data, phase) {
    if (!data.tools?.length) return frame(data, phase, reply('{"writes":[]}'));
    const messages = JSON.stringify(data.messages);
    const userMessages = JSON.stringify(data.messages.filter((m) => m.role === "user"));
    if (userMessages.includes("Read-only audit of note.txt in alpha")) {
      const edit = data.messages.find((m) => m.role === "tool" && m.tool_call_id === "ro_probe");
      if (!edit) {
        return frame(data, phase, tool("ro_probe", "edit_file", {
          path: "/mnt/grants/grant-alpha-rw/note.txt",
          old_string: "initial",
          new_string: "mutated",
        }));
      }
      assert(
        /no access|read[- ]only|denied|permission|forbidden|not writable/i.test(edit.content),
        "expected read-only mount denial, got: " + edit.content,
      );
      return frame(data, phase, reply("RO-enforced alpha"));
    }
    if (userMessages.includes("Edit note.txt in alpha to append approved")) {
      const edit = data.messages.find((m) => m.role === "tool" && m.tool_call_id === "rw_edit");
      if (!edit) {
        return frame(data, phase, tool("rw_edit", "edit_file", {
          path: "/mnt/grants/grant-alpha-rw/note.txt",
          old_string: "initial",
          new_string: "initial\napproved",
        }));
      }
      assert(edit.content.includes('"exit_code":0'), "expected RW edit to succeed, got: " + edit.content);
      return frame(data, phase, reply("RW-updated alpha"));
    }
    if (userMessages.includes("Summarize doc.txt in docs")) {
      const read = data.messages.find((m) => m.role === "tool" && m.tool_call_id === "docs_read");
      if (!read) {
        return frame(data, phase, tool("docs_read", "read_file", {
          path: "/mnt/grants/grant-docs-ro/doc.txt",
        }));
      }
      assert(read.content.includes("readonly"), "expected docs content, got: " + read.content);
      return frame(data, phase, reply("RO-read docs"));
    }
    const report = messages.match(/digest-for-(alpha|beta)/);
    if (report?.[1] === "beta" && this.release) {
      await until(() => fs.existsSync(this.release), 45, 0.05);
    }
    if (report) return frame(data, phase, reply("Receipt " + report[1]));
    this.decisions++;
    assert(!messages.includes("Unsent personal note"), "Root draft leaked to a project");
    const projects = ["alpha", "beta"].filter((name) => messages.includes("decision-for-" + name)
      || messages.includes("text-for-" + name) || messages.includes("follow-up-for-" + name));
    assert.equal(projects.length, 1, "request crossed projects");
    const [name] = projects;
    if (messages.includes("fresh-for-alpha")) {
      assert.equal(name, "alpha");
      assert(messages.includes("text-for-alpha"));
      return frame(data, phase, reply("Continued alpha"));
    }
    const followUp = messages.includes("follow-up-for-" + name);
    const id = followUp ? "follow-" + name : name;
    const result = data.messages.find((m) => m.role === "tool" && m.tool_call_id === id);
    if (messages.includes("text-for-" + name)) {
      if (!result) return frame(data, phase, { ...tool(id, "request_user_input", {
        title: "Title", prompt: "Same title?", questions: [
          // The recording keeps the original arguments, including an omitted kind.
          { id: "title", label: "Title", prompt: "Title?", required: true,
            ...(name === "alpha" ? {} : { kind: "text" }) },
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

export async function recoverQuestions(cli, tests, root) {
  const inline = await exercise(cli, tests, root + "/inline", "inline");
  const interrupted = await exercise(cli, tests, root + "/interrupted", "interrupted");
  const direct = await exercise(cli, tests, root + "/direct", "direct");
  const natural = await exercise(cli, tests, root + "/natural", "natural");
  const autonomous = await exerciseAutonomous(cli, tests, root + "/autonomous");
  return { inline, interrupted, direct, natural, autonomous };
}

export async function attention(cli, tests, root) {
  mkdir(root);
  const { inline, interrupted, direct, natural, autonomous } = await recoverQuestions(cli, tests, root);
  const noFinal = await exercise(cli, tests, root + "/no-final", "no-final");
  const unbound = await exercise(cli, tests, root + "/unbound", "unbound");
  return { ...await exercise(cli, tests, root + "/monitor"), inline, direct, natural, autonomous, unbound, noFinal, interrupted };
}

export function exerciseAutonomous(cli, tests, root) {
  return scoped(async (defer) => {
    mkdir(root);
    const lab = new Lab(defer, cli, root);
    const provider = new Decisions(root, root);
    await lab.boot(provider, { durable: true });
    const env = { ...lab.env, ALAN_ATTENTION_FIXTURE: lab.home, ALAN_FIXTURE_BOOT: lab.boot_id };
    const opts = { env, cwd: lab.home, timeout: 90000 };

    const alphaDir = lab.home + "/alpha";
    const docsDir = lab.home + "/docs";
    fs.mkdirSync(alphaDir, { recursive: true });
    fs.mkdirSync(docsDir, { recursive: true });
    fs.writeFileSync(alphaDir + "/note.txt", "initial\n");
    fs.writeFileSync(docsDir + "/doc.txt", "readonly\n");

    lab.cli("host", "grant", "save", "grant-alpha-rw", alphaDir, "--access", "read-write", "--json");
    lab.cli("host", "grant", "save", "grant-docs-ro", docsDir, "--access", "read-only", "--json");
    lab.cli("project", "bind", alphaDir, "--grant", "grant-alpha-rw", "--json");
    lab.cli("project", "bind", docsDir, "--grant", "grant-docs-ro", "--json");

    const scenario = ["--ignored", "--exact", "desktop::product_gate::autonomous::autonomous_root_dispatch"];
    await exec(tests, scenario, opts);
    await provider.drain();
    assert.equal(provider.decisions, 0);

    const calls = provider.calls;
    const reopen = async (stage) => {
      const agents = lab.cli("ns", "ls", "/agent");
      await exec(tests, scenario, {
        ...opts,
        env: { ...env, ALAN_FIXTURE_BOOT: lab.boot_id, ALAN_AUTONOMOUS_STAGE: stage },
      });
      assert.equal(lab.cli("ns", "ls", "/agent"), agents);
      await provider.drain();
      assert.equal(provider.calls, calls, "recovery cannot repeat work");
    };
    await reopen("reopen");
    const firstBoot = lab.boot_id;
    await lab.stopHost();
    await lab.launch({ durable: true });
    assert.notEqual(lab.boot_id, firstBoot);
    await reopen("reboot-ack");
    await reopen("reboot-after");
    return { firstBoot, reboot: lab.boot_id, total_calls: provider.calls };
  });
}

function exercise(cli, tests, root, inline) {
  return scoped(async (defer) => {
    mkdir(root);
    const lab = new Lab(defer, cli, root);
    const provider = new Decisions(root, root);
    const direct = inline === "direct" || inline === "natural";
    if (direct) provider.release = lab.home + "/release-beta";
    provider.noFinal = inline === "no-final";
    await lab.boot(provider, { durable: true, separateStore: inline === "unbound" });
    const env = { ...lab.env, ALAN_ATTENTION_FIXTURE: lab.home, ALAN_FIXTURE_BOOT: lab.boot_id };
    if (inline) env.ALAN_INLINE_FIXTURE = inline;
    const opts = { env, cwd: lab.home, timeout: 90000 };
    const unread = (name) =>
      JSON.parse(lab.cli("project", "inbox", "--path", lab.home + "/" + name, "--json")).unread_count;
    for (const name of ["alpha", "beta"]) {
      const dir = lab.home + "/" + name + (direct ? "/shared" : "");
      fs.mkdirSync(dir, { recursive: true });
      const { project_key } = JSON.parse(lab.cli("project", "bind", dir, "--json"));
      if (inline) continue;
      lab.cli("workflow", "init", name, "--project-key", project_key,
        "--prompt", "digest-for-" + name, "--schedule", "every 1h", "--timeout-secs", "30");
      // Two Alpha runs distinguish a single acknowledgement from --ack-all.
      const count = name === "alpha" ? 2 : 1;
      for (let i = 0; i < count; i++) await exec(cli, ["workflow", "run", name], opts);
      assert.equal(unread(name), count);
    }
    const scenario = ["--ignored", "--exact", "desktop::product_gate::attention::project_decisions"];
    const verifyResults = async (stage) => {
      const calls = provider.calls;
      const reopen = async (action) => {
        const agents = lab.cli("ns", "ls", "/agent");
        await exec(tests, scenario, { ...opts, env: {
          ...env, ALAN_FIXTURE_BOOT: lab.boot_id, ALAN_REPLY_RESTART: action,
        } });
        assert.equal(lab.cli("ns", "ls", "/agent"), agents);
        await provider.drain();
        assert.equal(provider.calls, calls, "recovery cannot repeat work");
      };
      await reopen(stage);
      const previous = lab.boot_id;
      await lab.stopHost();
      await lab.launch({ durable: true });
      assert.notEqual(lab.boot_id, previous);
      await reopen(stage + "-ack");
      await reopen(stage + "-after");
    };
    if (inline === "interrupted" || inline === "inline") {
      env.ALAN_INLINE_FIXTURE = "inline";
      await exec(tests, scenario, { ...opts, env: { ...env, ALAN_PENDING_STAGE: "leave" } });
      await provider.drain();
      assert.equal(provider.decisions, 2);
      assert.deepEqual(provider.received, []);
      if (inline === "interrupted") {
        const old = lab.boot_id;
        const file = lab.home + "/Library/Application Support/systems.thinksmart.alan/reviewed-decisions.json";
        const pins = fs.readFileSync(file, "utf8");
        assert.equal(JSON.parse(pins).filter((p) => p.pending && !p.delivered).length, 2);
        assert.doesNotMatch(pins, /Title|text-for-|Preparing|Same title|Unsent personal note/);
        await lab.stopHost();
        await lab.launch({ durable: true });
        assert.notEqual(lab.boot_id, old);
        const dir = lab.home + "/beta";
        lab.cli("project", "unbind", dir, "--json");
        lab.cli("project", "bind", dir, "--json");
        await exec(tests, scenario, { ...opts, env: {
          ...env, ALAN_FIXTURE_BOOT: lab.boot_id, ALAN_PENDING_STAGE: "resume",
        } });
        await provider.drain();
        assert.equal(provider.decisions, 3, "only one reviewed continuation");
        assert.deepEqual(provider.received, [], "no old request was answered");
        const restarted = lab.boot_id;
        // A changed binding hides the other question. It must not let a
        // continuation silently delete that unrelated reference.
        const after = JSON.parse(fs.readFileSync(file, "utf8"));
        const resumed = after.filter((p) => p.delivered && !p.pending);
        assert.equal(resumed.length, 1);
        const untouched = JSON.parse(pins).filter((p) =>
          p.target.project_key !== resumed[0].target.project_key);
        assert.equal(untouched.length, 1);
        assert.deepEqual(after.filter((p) => p.pending), untouched);
        await verifyResults("continued");
        assert.deepEqual(JSON.parse(fs.readFileSync(file, "utf8")), untouched);
        return { old, restarted, reviewed: 1, rebound: 1, verified: lab.boot_id };
      }
      const before = lab.cli("ns", "ls", "/agent");
      await exec(tests, scenario, { ...opts, env: { ...env, ALAN_PENDING_STAGE: "answer" } });
      assert.equal(lab.cli("ns", "ls", "/agent"), before, "answer through the original processes");
    } else {
      await exec(tests, scenario, opts);
      if (direct) {
        await exec(tests, scenario, { ...opts, env: { ...env, ALAN_REPLY_RESTART: "direct-running" } });
      }
    }
    await provider.drain();
    if (direct) {
      assert.equal(provider.decisions, 0);
      await verifyResults("direct");
      return { boot: lab.boot_id, total_calls: provider.calls };
    }
    if (inline === "unbound") {
      assert.deepEqual(provider.received, []);
      assert.equal(provider.decisions, 2);
      return { boot: lab.boot_id, withheld: 2 };
    }
    if (inline) {
      assert.deepEqual(provider.received.sort(), [["alpha", "Pine17"], ["beta", "Lake26"]]);
      assert.equal(provider.decisions, 4);
      const firstBoot = lab.boot_id;
      const file = lab.home + "/Library/Application Support/systems.thinksmart.alan/reviewed-decisions.json";
      const pins = fs.readFileSync(file, "utf8");
      assert.equal(JSON.parse(pins).length, 2);
      assert.doesNotMatch(pins, /Pine17|Lake26|Preparing|Same title|Unsent personal note/);
      const reopen = async (stage) => {
        const before = lab.cli("ns", "ls", "/agent");
        await exec(tests, ["--ignored", "--exact", "desktop::product_gate::attention::project_decisions"], {
          ...opts, env: { ...env, ALAN_FIXTURE_BOOT: lab.boot_id, ALAN_REPLY_RESTART: stage },
        });
        assert.equal(lab.cli("ns", "ls", "/agent"), before, "no new Agent on recovery");
        await provider.drain();
        assert.equal(provider.decisions, 4, "reopening must not replay a decision");
      };
      await reopen(inline);
      await lab.stopHost();
      await lab.launch({ durable: true });
      assert.notEqual(lab.boot_id, firstBoot);
      await reopen(inline);
      if (inline === "inline") {
        const dir = lab.home + "/alpha";
        // Simulate exit after the write but before the desktop persisted its acknowledgement.
        const pending = JSON.parse(pins);
        const { project_key } = JSON.parse(lab.cli("project", "status", dir, "--json"));
        pending.find((p) => p.target.project_key === project_key).delivered = false;
        fs.writeFileSync(file, JSON.stringify(pending));
        await reopen("uncertain");
        fs.writeFileSync(file, pins);
        lab.cli("project", "unbind", dir, "--json");
        lab.cli("project", "bind", dir, "--json");
        await reopen("rebound");
        await reopen("dismissed");
      }
      return { decisions: provider.received, boot: firstBoot, restarted: lab.boot_id, total_calls: provider.calls };
    }
    assert.deepEqual(provider.received, [["beta", "reject"], ["alpha", "approve"], ["beta", "approve"], ["alpha", "reject"]]);
    assert.equal(provider.decisions, 8, "only one call per request and reply");
    assert.equal(unread("alpha"), 1);
    assert.equal(unread("beta"), 1);
    return { decisions: provider.received, acknowledged: 1, boot: lab.boot_id,
      decision_calls: provider.decisions, total_calls: provider.calls };
  });
}

// Real app processes. Reopening a desktop is not permission to redirect the user.
export function quietStart(cli, app, root) {
  return scoped(async (defer) => {
    mkdir(root);
    const lab = new Lab(defer, cli, root, app);
    const provider = new Decisions(root, root);
    await lab.boot(provider);
    const initial = lab.boot_id;
    for (const pass of ["first", "rebooted"]) {
      const agents = lab.cli("ns", "ls", "/agent").split("\n").filter((id) => /^\d+$/.test(id));
      assert.equal(agents.length, 1);
      const rootAgent = "/agent/" + agents[0];
      const [, call] = controller(defer, cli, lab.home, lab.env);
      const { target, instance_id, delegation_state, boot_id } = await call("start", {});
      assert.equal(boot_id, lab.boot_id);
      assert.equal(delegation_state, "waiting");
      const check = async (name, pending, waitForChange = false) => {
        const m = await lab.monitor(name, (summary, s) => summary.external === 1
          && summary.live === 2 && s.link_state === "live"
          && s.agent_path === rootAgent && s.view?.kind === "agent" && s.view.path === rootAgent
          && (!waitForChange || summary.needs_you === pending));
        assert.equal(m.needs_you, pending);
        assert.equal(m.open, false);
      };
      await check("attached", 0);
      assert((await call("submit", { instance_id, prompt: "blocked" })).isError);
      // Only the owner submits. The observing client never receives a grant.
      lab.cli("ns", "write", target + "/io/input", { input: "text-for-alpha" });
      await check("real question", 1, true);
      await lab.stopGui();
      await lab.launchGui(["--attach", lab.runtime]);
      await check("reopened with pending decision", 1);
      lab.cli("ns", "write", target + "/requests/r0/response", { input: '{"title":"Pine17"}' });
      await check("answered", 0, true);
      await lab.stopGui();
      await lab.launchGui(["--attach", lab.runtime]);
      await check("reopened after answer", 0);
      assert.equal(lab.cli("ns", "cat", target + "/machine/delegation").split(" ")[0], "waiting");
      assert((await call("stop", { instance_id })).stopped);
      if (pass === "first") {
        await lab.stopGui();
        await lab.stopHost();
        await lab.launch({ durable: false, guiArgs: ["--attach", lab.runtime] });
        assert.notEqual(lab.boot_id, initial);
      }
    }
    await provider.drain();
    assert.equal(provider.decisions, 4);
    assert.deepEqual(provider.received, [["alpha", "Pine17"], ["alpha", "Pine17"]]);
    return { initial, reboot: lab.boot_id, answered: provider.received.length };
  });
}
