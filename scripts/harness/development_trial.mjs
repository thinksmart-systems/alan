// Operator side only. Run from the trusted checkout after reviewing the
// source and an independent rebuild. Never run a candidate's own copy.
// node scripts/harness/development_trial.mjs REVIEW SHA256 REQUEST AUTHOR CANDIDATE
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { once } from "node:events";
import { hashFile, json, read, scoped, sha, temp } from "./common.mjs";
import { Lab } from "./delivery_lab.mjs";

function check(review, request, author, candidate) {
  assert.match(review.source, /^[a-f0-9]{40}$/);
  for (const name of ["diff", "checks", "nonce", "author", "candidate"]) {
    assert.match(review[name], /^[a-f0-9]{64}$/);
  }
  assert.equal(review.outcome, "passed");
  assert.notEqual(review.author, review.candidate);
  assert.equal(hashFile(author), review.author, "author changed");
  assert.equal(hashFile(candidate), review.candidate, "candidate changed");
  const { source, candidate: digest, nonce } = review;
  assert.deepEqual(request, { source, candidate: digest, nonce }, "unexpected trial request");
}

// Only the independent controller supplies the approved digest, review file,
// reviewed binaries and private receipt directory. No executable path, command
// line, data store or permission comes from the author.
export function admit(file, approved, request, author, candidate, currentGrant) {
  const verify = () => {
    const bytes = read(file);
    assert.equal(sha(bytes), approved, "review changed");
    const review = JSON.parse(bytes);
    check(review, json(request), author, candidate);
    return review;
  };
  const review = verify();
  const grant = currentGrant();
  assert.ok(grant, "missing trial grant");
  const recheck = () => {
    verify();
    assert.deepEqual(currentGrant(), grant, "trial grant changed");
  };
  return {
    recheck,
    consume() {
      recheck();
      fs.writeFileSync(path.join(path.dirname(file), review.nonce + ".used"), approved, {
        flag: "wx", mode: 0o600,
      });
    },
  };
}

async function interrupt(host) {
  assert.equal(host.exitCode, null);
  assert.equal(host.signalCode, null);
  const exited = once(host, "exit");
  assert(host.kill("SIGKILL"));
  assert.equal((await exited)[1], "SIGKILL");
}

export async function trial(file, approved, request, author, candidate) {
  return scoped(async (defer) => {
    const dir = temp(defer);
    const baseline = new Lab(defer, author, dir);
    const project = temp(defer);
    const grant = () => {
      const grants = JSON.parse(baseline.cli("host", "grant", "list", "--json"));
      return grants.find((g) => g.id === "trial");
    };
    // Prove the predecessor is the reviewed build before using its CLI.
    const bytes = read(file);
    assert.equal(sha(bytes), approved);
    check(JSON.parse(bytes), json(request), author, candidate);
    baseline.cli("host", "grant", "save", "trial", project, "--access", "read-only");
    const gate = admit(file, approved, request, author, candidate, grant);
    const predecessor = await baseline.launch({ durable: true });
    const first = baseline.boot_id;
    const second = new Lab(defer, candidate, temp(defer));
    gate.consume();
    // Crash once on either side of the handover. The predecessor's store
    // and the candidate's store stay separate even during recovery.
    await interrupt(await second.launch({ durable: true }));
    const shadow = second.boot_id;
    assert.equal(predecessor.exitCode, null);
    assert.equal(predecessor.signalCode, null);
    gate.recheck();
    const host = await second.launch({ durable: true });
    gate.recheck();
    await baseline.stopHost();
    try {
      gate.recheck();
      await interrupt(host);
    } finally {
      // Revocation or a missing candidate cannot veto offline recovery.
      assert.equal(hashFile(author), JSON.parse(bytes).author);
      await baseline.launch({ durable: true });
    }
    gate.recheck();
    const boots = [first, shadow, second.boot_id, baseline.boot_id];
    assert.equal(new Set(boots).size, 4);
    baseline.cli("host", "grant", "revoke", "trial");
    assert.throws(gate.recheck, /trial grant changed/);
    return { approved, boots, recovered: true, revoked: true };
  });
}

if (import.meta.main) {
  process.umask(0o077);
  assert.equal(process.argv.length, 7, "expected REVIEW SHA256 REQUEST AUTHOR CANDIDATE");
  console.log(JSON.stringify(await trial(...process.argv.slice(2))));
}
