import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import { scoped, temp, write, read, json, save } from "./common.mjs";
import { collect, matrix, hashes, validate } from "./collect_routing_shadow_clients.mjs";
function script(root, content) {
  const bin = root + "/fixture";
  write(bin, "#!/bin/sh\nset -eu\n" + content + "\n");
  fs.chmodSync(bin, 0o700);
  return bin;
}
test("redirected timeout retains terminal output", () =>
  scoped(async (defer) => {
    const root = temp(defer),
      bin = script(root, 'printf "failure detail"; exec sleep 12');
    // Allow a loaded runner to schedule the shell before testing the timeout.
    await assert.rejects(
      collect(bin, { input: "pwd" }, "redirected", root + "/case.json", "typed", 3),
      /did not settle/,
    );
    assert.equal(read(root + "/case.terminal"), "failure detail");
  }));
test("unsupported response requires a real pending request", () =>
  scoped(async (defer) => {
    const root = temp(defer),
      report = root + "/case.json",
      data = {
        unsupported: true,
        client_error: "needs interactive input",
        request: { kind: "structured_input", status: "pending" },
        ...hashes(),
      };
    save(root + "/pending", data);
    const bin = script(
      root,
      'base=`dirname "$2"`\ntouch "$base/case.ready"\ncat > "$base/input"\ncp "$base/pending" "$2"\nwhile [ ! -f "$base/case.timing-ack" ]; do sleep .02; done',
    );
    const t = { input: "!opaque", pending_response: true };
    assert((await collect(bin, t, "redirected", report)).unsupported);
    assert.equal(read(root + "/input"), ":Prepare qualification response");
    const timing = json(root + "/case.timing.json");
    assert(timing.elapsed_ms >= 0 && timing.clock === "performance.now");
    assert.equal(read(root + "/case.timing-ack"), "recorded");
    assert.throws(() => validate(data, { input: "pwd" }, "redirected", "typed"));
    data.request.status = "answered";
    assert.throws(() => validate(data, t, "redirected", "typed"));
  }));
test("post-exit artifact cannot supply admission timing", () =>
  scoped(async (defer) => {
    const root = temp(defer),
      bin = script(root, 'printf "{}" > "$2"');
    await assert.rejects(
      collect(bin, { input: "pwd" }, "redirected", root + "/case.json"),
      /missing native admission timing/,
    );
    assert(!fs.existsSync(root + "/case.timing-ack"));
  }));
test("failed attempts remain in manifest without retry", () =>
  scoped(async (defer) => {
    const root = temp(defer),
      binary = root + "/dummy",
      output = root + "/evidence";
    write(binary, "dummy");
    let hits = 0;
    await assert.rejects(
      matrix({ binary, output, case: "route-001", baseline: "generation" }, () => {
        hits++;
        throw new DOMException("timeout", "TimeoutError");
      }),
      /timeout/,
    );
    const m = json(output + "/manifest.json"),
      [row] = m.records;
    assert.equal(hits, 1);
    assert.equal(m.records.length, 1);
    assert.deepEqual([row.case_id, row.surface, row.repeat], ["route-001", "interactive", 0]);
    assert(row.collection_state === "failed" && row.error_type === "TimeoutError" && !("outcome" in row));
    assert.equal(m.checkout_commit_at_collection.length, 40);
  }));
test("interactive paste uses a real terminal and waits for completion", () =>
  scoped(async (defer) => {
    const root = temp(defer),
      report = root + "/case.json",
      bin = root + "/fixture";
    const t = { input: "!echo $HOME" },
      data = {
        prefix_record: { intent: "command", body: t.input.slice(1), submission_id: "s1" },
        completion: { submission_ids: ["s1"] },
        observation: null,
        ...hashes(),
      };
    write(
      bin,
      "#!" +
        process.execPath +
        "\n" +
        String.raw`
    const fs=require("node:fs");
    process.stdin.setRawMode(true);
    process.stdout.write("\x1b[6n\x1b[?25h");
    let body="";
    process.stdin.on("data",b=>{
      body+=b.toString();
      if(body.includes("\x04"))process.exit(0);
      if(body.includes("\x1b[201~\r")){
        fs.writeFileSync(process.argv[3]+".input",body);
        fs.writeFileSync(process.argv[3],${JSON.stringify(JSON.stringify(data))});
      }
    });
  `,
    );
    fs.chmodSync(bin, 0o700);
    assert.deepEqual(await collect(bin, t, "interactive", report, "prefix", 5), data);
    assert.equal(read(report + ".input"), "\x1b[1;1R\x1b[200~" + t.input + "\x1b[201~\r");
  }));
