import test from "node:test";
import assert from "node:assert/strict";
import { admit } from "./development_trial.mjs";
import { hashFile, save, scoped, sha, temp, write } from "./common.mjs";

function fixture(defer) {
  const root = temp(defer);
  const files = ["review", "request", "author", "candidate"].map((x) => root + "/" + x);
  const [file, request, author, candidate] = files;
  write(author, "A");
  write(candidate, "B");
  const req = { source: "a".repeat(40), nonce: sha("once"), candidate: hashFile(candidate) };
  const evidence = {
    ...req, diff: sha("change"), checks: sha("independent tests"),
    author: hashFile(author), outcome: "passed",
  };
  save(file, evidence);
  save(request, req);
  const owner = { grant: { id: "trial", revision: 1 } };
  const approve = () => admit(file, hashFile(file), request, author, candidate, () => owner.grant);
  return { files, owner, evidence, approve };
}

test("approval belongs to one transition even across controller restarts", () =>
  scoped(async (defer) => {
    const { approve } = fixture(defer);
    const first = approve();
    first.consume();
    first.recheck();
    assert.throws(() => approve().consume(), { code: "EEXIST" });
  }));

test("a failed run cannot start a trial", () =>
  scoped(async (defer) => {
    const { files, evidence, approve } = fixture(defer);
    save(files[0], { ...evidence, outcome: "failed" });
    assert.throws(approve, /passed/);
  }));

for (const [i, name] of ["review", "request", "author", "candidate", "revocation", "replacement"].entries()) {
  test("stop on " + name + " change before or after launch", () =>
    scoped(async (defer) => {
      const { files, owner, approve } = fixture(defer);
      const gate = approve();
      if (i < files.length) save(files[i], {});
      else owner.grant = i === 4 ? undefined : { id: "trial", revision: 2 };
      assert.throws(gate.consume);
      assert.throws(gate.recheck);
    }));
}
