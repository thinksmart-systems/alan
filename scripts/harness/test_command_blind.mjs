import test from "node:test";
import assert from "node:assert/strict";
import { covered, grade, exactDocument } from "./command_blind.mjs";
import { draw } from "./command_cases.mjs";

test("fresh questions differ from the first panel and keep private checks", () => {
  const before = draw(false),
    after = draw();
  assert.equal(new Set([...before, ...after].map((t) => t.id)).size, 60);
  for (const panel of [before, after]) {
    assert.equal(panel.filter((t) => t.existing).length, 6);
    assert.equal(panel.filter((t) => t.wide).length, 6);
    assert.equal(panel.filter((t) => t.once).length, 6);
    for (const task of panel) {
      assert.equal(typeof task.publicPrompt, "string");
      assert.deepEqual(task.checks[0][0], task.input);
      assert(task.once || task.checks.length >= 5);
      assert(!task.publicPrompt.includes("9223372036854775807"));
    }
  }
});

test("only successful checks on the returned proposal count, including entry examples", () => {
  const task = { input: [3] };
  const answer = { run: "foo", examples: [{ run: "foo", input: [], want: 0 }] };
  const explicit = { proposal: answer, input: [3] };
  assert(covered(task, answer, [explicit]));
  assert(!covered(task, answer, [{ ...explicit, input: [] }]));
  assert(!covered(task, answer, [{ ...explicit, proposal: {} }]));
  assert(!covered(task, answer, [{ input: [3], error: "example" }]));
  const changed = { ...answer, examples: [{ run: "helper", input: [], want: 0 }] };
  assert(!covered(task, changed, [{ ...explicit, proposal: changed }]));
  assert(
    covered(task, changed, [
      { input: [3], proposal: changed },
      { input: [4], proposal: changed },
    ]),
  );
});

test("no credit for an unnecessary extension, delegation or unverified answer", () => {
  const task = { id: "a", once: true, checks: [[[], 3]] };
  const ok = { answer: "3", attempts: [], actions: [] };
  assert(grade(null, task, ok).first);
  assert(!grade(null, task, { ...ok, answer: '{"answer":3}' }).passed);
  assert(!grade(null, task, { ...ok, attempts: [{}] }).passed);
  assert(!grade(null, task, { ...ok, actions: [["spawn_subagent", "completed"]] }).passed);
  assert(!grade(null, { ...task, once: false }, ok).passed);
});

test("examples at signed 64-bit boundaries round-trip as JSON numbers", () => {
  const text = '{"input":[-9223372036854775808,9223372036854775807,9007199254740993]}';
  assert.equal(JSON.stringify(exactDocument(text)), text);
  assert.notEqual(JSON.stringify(JSON.parse(text)), text);
});
