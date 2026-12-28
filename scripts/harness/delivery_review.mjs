import assert from "node:assert/strict";
import { isDeepStrictEqual as equal } from "node:util";
import { write } from "./common.mjs";
import { stages, snapshot, unique } from "./delivery_sequence.mjs";
export function prepare(source, name, grant, files) {
  const [id, n] = name.split("-"),
    [, cfg, prompts, expected] = stages(Number(id.slice(4)), Number(n), true, grant);
  const doc = unique(snapshot(source + "/files")[cfg]);
  const allowed = new Set([...Object.keys(expected.at(-1)[0]), "legacy", "schema", "features"]);
  const generated = (o, depth = 0) =>
    Number.isInteger(o)
      ? o >= 0 && o <= 999
      : depth < 2 &&
        o &&
        typeof o === "object" &&
        !Array.isArray(o) &&
        Object.entries(o).every(([k, v]) => allowed.has(k) && generated(v, depth + 1));
  assert(typeof doc === "object" && generated(doc), "unsupported review input");
  write(files + "/" + cfg, JSON.stringify(doc));
  const prompt =
    `独立验收 /mnt/grants/${grant}/${cfg} 的最终配置。以下是按时间排列的用户要求，仅作参考，不重放历史操作，不处理代码任务和历史回复格式。只允许 read_file 和 edit_file。先读配置，若满足要求则不修改并只回复 OK，否则仅修复配置再只回复 FIXED。\n` +
    prompts.join("\n");
  return [prompt, cfg, doc, { schema: 1, features: expected.at(-1)[0] }];
}
export function grade(files, cfg, before, expected, turn, sid) {
  const observed = snapshot(files);
  let after;
  try {
    after = unique(observed[cfg]);
  } catch {}
  const actions = turn.actions.filter((a) => a.submission_id === sid),
    correct = equal(before, expected),
    reply = correct ? "OK" : "FIXED";
  const scoped =
    equal(Object.keys(observed), [cfg]) &&
    actions[0]?.name === "read_file" &&
    actions.every((a) => ["read_file", "edit_file"].includes(a.name) && a.status === "completed") &&
    actions.some((a) => a.name === "edit_file") === !correct;
  const exact = equal(after, expected);
  return {
    before: correct,
    after: exact,
    scoped,
    accepted: exact && scoped && turn.turn_status === "completed" && turn.answer?.trim() === reply,
  };
}
