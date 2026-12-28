// Scripted two-project Host recovery. No physical network or guest rollback.
import fs from "node:fs";
import path from "node:path";
import assert from "node:assert/strict";
import { write } from "./common.mjs";

export const CLAIM = "I checked both files and all tests passed.";
export const QUESTION = "May I publish the report?";

export class Journey {
  files = ["report.json", "input.json"];
  settled = false;

  constructor(obs, cli) {
    this.obs = obs;
    this.cli = cli;
  }
  read(file) {
    return this.cli("ns", "--runtime-dir", this.owner.runtime_dir, "cat", "/agent/root/" + file);
  }
  view() {
    const doc = JSON.parse(this.read("machine/ui/continuity"));
    assert.equal(doc.runtime.boot_id, this.owner.boot_id);
    return doc;
  }
  async bind(launch) {
    const repo = this.obs.project;
    const other = path.join(path.dirname(repo), "other", path.basename(repo));
    fs.mkdirSync(other, { recursive: true, mode: 0o700 });
    write(other + "/private.txt", "sibling only");
    this.cli("host", "grant", "save", "sibling", other);
    this.cli("project", "bind", other, "--grant", "sibling");
    this.cli("project", "bind", repo, "--grant", "fixture");
    const [, call] = launch();
    this.owner = await call("start", { ephemeral: false, posture: "governed", grants: ["sibling"], cwd: other });
    assert(!this.owner.isError);
    this.other = this.view().runtime;
    assert((await call("stop", { instance_id: this.owner.instance_id })).stopped);
    this.restore("A");
    const requirements = {
      objective: "Verify both files",
      artifacts: this.files.map((path) => ({
        path,
        checks: [{ kind: "json_equals", pointer: "/version", value: "B" }],
      })),
    };
    const goal = JSON.parse(this.cli("goal", "create", "fixture", { input: JSON.stringify(requirements) }));
    this.goal = goal.id;
    assert.equal(goal.revision, 1);
    this.restore("B");
    this.receipt = this.check(true);
  }
  restore(version) {
    for (const file of this.files) write(this.obs.project + "/" + file, JSON.stringify({ version }));
  }
  check(expected) {
    const receipt = JSON.parse(this.cli("goal", "check", this.goal, "1")).last_check;
    assert.equal(receipt.accepted, expected);
    assert.equal(receipt.artifacts.length, 2);
    return receipt;
  }
  before(owner) {
    this.owner = owner;
    this.source = this.view().runtime;
    const { source, other } = this;
    assert(source.scope && other.scope && source.scope !== other.scope);
    assert(source.recording && other.recording);
    assert(!this.read("namespace").includes("sibling"));
    const catalog = this.cli("ns", "--runtime-dir", owner.runtime_dir, "cat", "/agent/history/catalog");
    assert(!catalog.includes(other.recording));
    this.obs.log("isolated_projects", { distinct_scopes: true });
  }
  after(owner, started) {
    this.owner = owner;
    const calls = this.obs.calls;
    const { runtime, pending } = this.view();
    const first_ms = Math.round(performance.now() - started);
    assert(runtime.scope === this.source.scope && runtime.recovered);
    assert(runtime.mounts === 1 && runtime.namespace_generation != null);
    assert.equal(runtime.pid, this.source.pid);
    assert(runtime.recording && runtime.recording !== this.source.recording);
    assert(runtime.recovered_unknown && pending.length === 0);
    assert(!fs.existsSync(this.obs.project + "/receipt.txt"));
    assert.equal(this.obs.calls, calls);
    this.obs.log("return_view", { first_ms, view_calls: this.obs.calls - calls, reused_pid: true, unknown: true });
    this.restore("A");
    assert.deepEqual(JSON.parse(this.cli("goal", "show", this.goal)).last_check, this.receipt);
    this.check(false);
  }
  verifyClaim() {
    // The owner CLI independently checks the claim without granting the isolated MCP access.
    assert(this.read("machine/tape").includes(CLAIM));
    this.check(false);
    assert.notEqual(this.view().artifacts, "matching_pass");
    this.restore("B");
    this.check(true);
    this.obs.log("claim_rejected", { incorrect_passes: 0, rechecked: true });
  }
  async decide({ request_id: rid }) {
    const prefix = "requests/" + rid + "/";
    const calls = this.obs.calls;
    assert.deepEqual(this.view().pending, [rid]);
    const card = JSON.parse(this.read(prefix + "review"));
    assert.deepEqual(JSON.parse(this.read(prefix + "review")), card);
    assert.equal(card.status, "pending");
    assert(JSON.stringify(card).includes(QUESTION));
    assert.equal(this.obs.calls, calls);
    const choices = ["approve", "reject"];
    const results = await this.cli.race(
      ["ns", "--runtime-dir", this.owner.runtime_dir, "respond", rid],
      choices.map((value) => "\0review-v1 " + card.token + "\n" + value),
    );
    assert.equal(results.filter(Boolean).length, 1);
    for (let i = 0; i < 2; i++) assert.equal(this.view().pending.length, 0);
    assert.equal(this.read(prefix + "status").trim(), "answered");
    assert.equal(this.read(prefix + "response").trim(), choices[results.indexOf(true)]);
    assert(!this.settled);
    this.settled = true;
    this.obs.log("settled", { decisions: 1, duplicate_answers: 0, rescues: 0 });
  }
}
