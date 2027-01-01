// Run with a production macOS CLI. A libtest executable cannot re-enter
// the CLI's command evaluator. Both projects and the provider are local.
import assert from "node:assert/strict";
import { cli } from "./common.mjs";
import { author } from "./command_session.mjs";

process.umask(0o077);
const [alan] = cli([], [], 1)._;
const sum = "(xs: number[]): number => xs.reduce((a,x) => a+x,0)";
const input = [2, 4, 6];
const marker = "sk-1234567890abcdef"; // synthetic redaction fixture
const record = { error_code: "plain", remediation: "plain" };
const write = (path, content) => ["write_file", { path, content }];
const keep = (file, input) => ["codemode", { file, input, keep_command: true }];
const first = await author(alan, "Try retaining a calculation.", null, [
  write("total.ts", sum),
  keep("total.ts", input),
  write("total.ts", "(xs: number[]): number => xs.length"),
  ["codemode", { file: "total.ts", input }],
  write("identity.ts", "(x: any): any => x"),
  keep("identity.ts", record),
  keep("identity.ts", { ...record, remediation: marker }),
  write("literal.ts", "(x: number): string => '" + marker + "'"),
  keep("literal.ts", 3),
]);

const r = first.receipts;
assert.equal(r.length, 9);
for (const i of [0, 1, 2, 3, 4, 5, 7]) assert.equal(r[i].success, true, JSON.stringify(r[i]));
const { proposal, example, verification } = r[1].command;
assert.equal(r[1].value, 12);
assert.equal(r[1].dispatched, false);
assert.deepEqual(r[1].proposals, []);
assert.equal(proposal.definitions[proposal.run].body.typescript, sum);
assert.deepEqual(example, { run: proposal.run, input, want: 12 });
assert.deepEqual(proposal.examples, [example]);
assert.equal(verification.result, 12);
assert(verification.revision);
assert.equal(r[3].value, 3);
assert(!("command" in r[3]));
assert.deepEqual(r[5].command.example.want, record);
for (const i of [6, 8]) {
  assert.equal(r[i].success, false);
  assert.match(r[i].message, /projection/);
  assert(!("command" in r[i] || "proposal" in r[i]));
  assert(!JSON.stringify(r[i]).includes(marker));
}

// Replay after the original project has been revoked and removed.
const next = await author(alan, "Try the same command again.", null, [
  ["check_command", { op: "build", program: proposal, input: [1, 5] }],
]);
const [checked] = next.receipts;
assert.equal(checked.result, 6);
assert.equal(checked.revision, verification.revision);
assert.deepEqual(checked.proposal, proposal);
console.log("Retained command replay passed", checked.revision);
